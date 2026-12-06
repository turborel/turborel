//! \[EXTENSION\] (RULES.md D3774) A parallel scan of a table whose rows lie
//! on other ranges too. Its own range's rows are split into morsels as any
//! scan's are, and the workers read them at once. The other ranges each
//! run their piece of the scan at the same time, every range asked before
//! any answer is read (`span/pieces.rs`), the filter of the scan and the
//! runtime filters told it sent with each piece, so a range sends only the
//! rows they keep. Their rows are then more morsels of the same split,
//! read by the workers as the others are. That is the scatter and gather
//! of a parallel database, each site scanning its own partition and the
//! results merged where the query runs [DeWitt and Gray, "Parallel
//! Database Systems: The Future of High Performance Database Systems",
//! CACM 35(6), 1992]. A morsel of another range's rows gives them by
//! batch with every column decoded, as a split may where it cannot leave
//! a column late (`Split::morsel_batches`).

use std::sync::Arc;

use crate::error::Result;
use crate::exec::Db;
use crate::exec::batch::Told;
use crate::logical::Cond;
use crate::physical::{Plan, Watch};
use crate::storage::{Batches, Row, RowId, Rows, Split, batches_of};
use crate::txn::TxId;

/// A split of a table's own rows, and morsels of its other ranges' rows
/// after them.
struct Ranged {
    split: Arc<dyn Split>,
    other: Vec<Arc<[Row]>>,
    columns: Vec<usize>,
}

impl Ranged {
    /// The rows of morsel `n`, if it is one of the other ranges'.
    fn other(&self, n: usize) -> Option<Rows> {
        let at = n.checked_sub(self.split.morsels())?;
        let rows = Arc::clone(self.other.get(at)?);
        Some(Box::new((0..rows.len()).filter_map(move |p| Some(Ok((RowId::try_from(p).ok()?, rows.get(p)?.clone()))))))
    }
}

impl Split for Ranged {
    fn morsels(&self) -> usize {
        self.split.morsels().saturating_add(self.other.len())
    }

    fn morsel(&self, n: usize) -> Rows {
        self.other(n).unwrap_or_else(|| self.split.morsel(n))
    }

    fn morsel_batches(&self, n: usize, late: &[usize]) -> Option<Batches> {
        match self.other(n) {
            Some(rows) => Some(batches_of(rows, &self.columns)),
            None => self.split.morsel_batches(n, late),
        }
    }

    fn morsel_measured(&self, n: usize, asked: (&[usize], &[usize])) -> Option<Batches> {
        match self.other(n) {
            Some(rows) => Some(batches_of(rows, &self.columns)),
            None => self.split.morsel_measured(n, asked),
        }
    }
}

/// The scan `plan` reads of a table on the other ranges, the filter of
/// `cond` over it if a piece can carry it: none if its keys reach none.
pub(super) struct Reaching<'a> {
    pub(super) plan: Plan,
    pub(super) cond: Option<&'a Cond>,
    pub(super) told: &'a [Told],
}

/// `split`, a scan's of its own range's rows, with the rows `reaching`
/// reads on the other ranges after it in morsels of about `size` rows.
/// None if they are none.
///
/// # Errors
///
/// A branch's, as of a link lost.
pub(super) fn ranged(
    split: Arc<dyn Split>,
    reaching: Reaching<'_>,
    (db, tx): (&Db, TxId),
    (columns, size): (&[usize], usize),
) -> Result<Arc<dyn Split>> {
    let Reaching { plan, cond, told } = reaching;
    let filtered =
        cond.map(|c| Plan::Filter { cond: c.clone(), detail: String::new(), est: 0.0_f64, of_read: false, input: Box::new(plan.clone()) });
    let sent = match filtered {
        Some(f) if crate::spread::fragment::encode(&f, db, &[]).is_some() => f,
        _ => plan,
    };
    let Some(rows) = crate::exec::spanned::others(sent, (db, tx), &Told::put_shipped(told))? else { return Ok(split) };
    let other: Vec<Arc<[Row]>> = rows.chunks(size.max(1)).map(Arc::from).collect();
    Ok(Arc::new(Ranged { split, other, columns: columns.to_vec() }))
}

/// Whether a scan that may read other ranges' rows, as `reaches` says,
/// does, if it can be split by `rows`; none if it cannot, as a part cut
/// where a member cut its own, whose cuts name its own range's rows alone.
pub(super) fn reaching(reaches: bool, rows: super::cut::Cutting<'_>) -> Option<bool> {
    (!reaches || rows.size().is_some()).then_some(reaches)
}

/// A scan of every row of `columns` of `table`, as a piece sends it.
pub(super) fn seq_scan(table: &crate::catalog::QualifiedName, columns: &[usize], watch: &Watch) -> Plan {
    Plan::SeqScan {
        table: table.clone(),
        columns: columns.to_vec(),
        rows: 0,
        cost: 0.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
        watch: watch.clone(),
    }
}
