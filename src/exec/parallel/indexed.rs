//! \[DESIGN\] An index scan run by morsels (RULES.md D297). The range of
//! keys its probe reads is cut at keys of the index's own (`Index::ranges`),
//! a B-link tree's at its inner nodes' keys, each part's entries a morsel,
//! each entry's row read as the scan alone reads it (`exec/scan.rs`). The
//! parts are in key order, and each morsel's rows in its part's, so the
//! morsels in order give the rows in the order the scan gives them. The
//! read is recorded once for the whole scan, as the scan records it.
//!
//! The keys it is cut at are said (`Split::cuts`), so another member of a
//! replica group cuts its own copy of the index at them, its morsels the
//! same entries (RULES.md D1508). Each method cuts in an order of its
//! entries every member shares (RULES.md D1570). A scan deciding a
//! conjunct of each entry (RULES.md D85) decides it in each morsel as the
//! scan alone does.

use std::sync::{Arc, Mutex, PoisonError};

use crate::catalog::{IndexDesc, KeyShape, QualifiedName};
use crate::error::Result;
use crate::exec::entries::{Reading, entry_row};
use crate::exec::read::Asked;
use crate::exec::scan::Deciding;
use crate::exec::{Db, broken};
use crate::index::{Entries, KeyProjection, Probe, Uses, Using, part_of};
use crate::physical::Decided;
use crate::storage::{Cuts, Rows, Split, TableStorage};
use crate::txn::TxId;

/// An index scan's parts, each a morsel.
struct IndexSplit {
    storage: Arc<dyn TableStorage>,
    ix: Arc<KeyShape>,
    /// The table's width, of a scan covering the columns it reads.
    width: Option<usize>,
    columns: Vec<usize>,
    projection: Option<Arc<dyn KeyProjection>>,
    tx: TxId,
    /// What the table said before the index was cut, which a row is asked
    /// visible to every reader with (`TableStorage::visible_mark`).
    mark: u64,
    /// Each part's entries, taken by the morsel that reads it.
    parts: Vec<Mutex<Option<Entries>>>,
    /// The keys its range was cut at, the last of each part but the last.
    cuts: Vec<Vec<u8>>,
    /// The index's counts (RULES.md D522). The scan's search is counted as
    /// the scan is dropped, and each part's entries, as the part is.
    uses: Option<Arc<Uses>>,
    /// The conjunct it decides of each entry, if any, and what each
    /// morsel decides it with.
    deciding: Option<(Decided, Db, QualifiedName)>,
    _search: Using,
}

/// What an index scan reads. That is its table, index, probe, the columns it
/// reads and whether it covers them.
pub(super) struct Scanned<'a> {
    pub(super) table: &'a QualifiedName,
    pub(super) index: &'a str,
    pub(super) probe: &'a Probe,
    pub(super) columns: &'a [usize],
    pub(super) covering: bool,
    /// The conjunct it decides of each entry, if any (RULES.md D85).
    pub(super) decided: Option<&'a Decided>,
}

/// The scan `scanned` split for `tx` into parts of about `rows` rows of
/// the `est` it is estimated to read, its read recorded. It is none if its index
/// cannot cut its range.
///
/// # Errors
///
/// As finding the index, or recording the read, fails.
pub(super) fn split(db: &Db, tx: TxId, scanned: &Scanned<'_>, (est, rows): (usize, usize)) -> Result<Option<Arc<dyn Split>>> {
    let most = est.div_ceil(rows.max(1)).max(1);
    let Some(cuts) = db.index_of(scanned.index)?.cuts(scanned.probe, most) else { return Ok(None) };
    split_at(db, tx, scanned, cuts)
}

/// \[DESIGN\] (RULES.md D1508) As `split`, its range cut at `cuts`, keys
/// of its index as it or its copy on another member holds them. It is none
/// if its index cannot cut its range so.
///
/// # Errors
///
/// As `split`.
pub(super) fn split_at(db: &Db, tx: TxId, scanned: &Scanned<'_>, cuts: Vec<Vec<u8>>) -> Result<Option<Arc<dyn Split>>> {
    let Scanned { table, index, probe, columns, covering, decided } = *scanned;
    let storage: Arc<dyn TableStorage> = if crate::catalog::is_global_index(index) {
        Arc::new(crate::db::partitions::dispatch::Dispatched::of(db, table)?)
    } else {
        Arc::clone(db.storage_of(table)?)
    };
    let ix = db.catalog.index(index).map(IndexDesc::key_shape).ok_or_else(|| broken("an index scan run in parallel has no index"))?;
    let (found, uses) = (db.index_of(index)?, db.uses_of(index));
    // Before the index is read, as the scan takes it (`exec/scan.rs`).
    let mark = storage.visible_mark();
    let Some(parts) = Arc::clone(found).ranges_at(probe, &cuts) else { return Ok(None) };
    Asked::of(&**found, &ix, probe).record(&*storage, tx)?;
    let width = covering.then(|| db.catalog.table(table).map(|t| t.columns.len())).flatten();
    let projection = found.key_projection();
    let parts = parts.into_iter().map(|p| Mutex::new(Some(p))).collect();
    let mut search = Using::of(uses.clone());
    search.searched();
    let (ix, columns) = (Arc::new(ix), columns.to_vec());
    let deciding = decided.map(|d| (d.clone(), db.clone(), table.clone()));
    Ok(Some(Arc::new(IndexSplit { storage, ix, width, columns, projection, tx, mark, parts, cuts, uses, deciding, _search: search })))
}

impl Split for IndexSplit {
    fn morsels(&self) -> usize {
        self.parts.len()
    }

    fn morsel(&self, n: usize) -> Rows {
        let taken = self.parts.get(n).and_then(|p| p.lock().unwrap_or_else(PoisonError::into_inner).take());
        let Some(entries) = taken else { return Box::new(std::iter::once(Err(broken("a part of an index scan read twice")))) };
        let (storage, ix, width, tx) = (Arc::clone(&self.storage), Arc::clone(&self.ix), self.width, self.tx);
        let mut reading = Reading::of(&ix, Some(&self.columns), self.projection.clone()).marked(self.mark);
        let unread = self.columns.is_empty();
        let deciding = self.deciding.as_ref().map(|(d, db, table)| Deciding::new(d.clone(), db, tx, table, (unread, false)));
        Box::new(part_of(entries, self.uses.clone()).filter_map(move |entry| {
            let read = |(key, id)| {
                let row = match &deciding {
                    Some(deciding) => deciding.row((&*storage, &ix), &mut reading, (tx, id), &key)?,
                    None => entry_row(&*storage, (&ix, width), &mut reading, (tx, id), key)?,
                };
                Ok(row.map(|row| (id, row)))
            };
            entry.and_then(read).transpose()
        }))
    }

    /// \[DESIGN\] (RULES.md D1508) The keys its range was cut at, which
    /// mean the same entries in its index on any member.
    fn cuts(&self) -> Option<Cuts> {
        Some(Cuts::Keys(self.cuts.clone()))
    }
}
