//! \[EXTENSION\] (RULES.md D3774) Batch streams of a table whose rows lie
//! on other ranges too. Its scan's batches are its own range's, read as
//! any scan's, and then the other ranges' rows, gathered. The runtime
//! filters told the scan go with it to each range, which drops there the
//! rows they drop before sending any (`table/runtime/shipped.rs`), and
//! they judge the rows again here, as they judge a gathered index scan's.
//! A scan in an order is read by rows, as its ranges give them in the
//! order of their keys (`exec/spanned.rs`). A filter's input of such a
//! table is not told its conjuncts by the storage here alone; its rows are
//! read through its scan and the filter judges them.

use std::collections::{BTreeSet, VecDeque};

use super::joined::gathered;
use super::late::Deferred;
use super::runtime::{self, Told};
use super::stream::{self, Batches};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::error::Result;
use crate::exec::{Db, RowIter};
use crate::physical::Plan;
use crate::storage::{BATCH_ROWS, Row, sel};
use crate::txn::TxId;

/// Whether a scan of `table` may read rows of other ranges.
pub(super) fn reaches(db: &State, table: &QualifiedName) -> bool {
    crate::exec::reach::table_reaches(db, table)
}

/// Whether `plan`, a filter's input, is one `stream::told` reads: a scan
/// in no order, which it tells the filter's simple conjuncts, or a counted
/// operator, whose rows it counts, of a table whose rows lie here alone.
pub(super) fn told_scan(plan: &Plan, db: &State) -> bool {
    match plan {
        Plan::SeqScan { table, order, .. } => order.is_empty() && !reaches(db, table),
        Plan::Counted(c) => !matches!(&c.input, Plan::SeqScan { table, .. } if reaches(db, table)),
        _ => false,
    }
}

/// The batches of `scan`, a table's scan: its own range's, then, if it
/// reaches other ranges, theirs.
///
/// # Errors
///
/// As `stream::scan_batches`, and a branch's.
pub(super) fn scan_batches(scan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Batches> {
    let other = others(&scan, (db, tx), deferred)?;
    let here = stream::scan_batches(scan, (db, tx), deferred)?;
    Ok(match other {
        Some(other) => Box::new(here.chain(other)),
        None => here,
    })
}

/// The batches of the rows `scan` reads on other ranges, judged by the
/// filters told it, none if it reaches none.
fn others(scan: &Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Option<Batches>> {
    let Plan::SeqScan { table, columns, .. } = scan else { return Ok(None) };
    if !reaches(db, table) {
        return Ok(None);
    }
    let told = deferred.filters().to_vec();
    let Some(rows) = crate::exec::spanned::others(scan.clone(), (db, tx), &Told::put_shipped(&told))? else { return Ok(None) };
    let batches = gathered(Box::new(rows.into_iter().map(Ok)), columns);
    Ok(Some(runtime::applied(batches, told, columns, (db, false))))
}

/// \[EXTENSION\] `rows`, each of a table's width or more, judged by the
/// runtime filters `told` holds (`Told::put_shipped`), as a range sends
/// those of a piece of a scan another range asked of it.
///
/// # Errors
///
/// SQLCODE -919 if `told` is cut short.
pub(crate) fn judged_there(rows: RowIter, told: &[u8], db: &Db) -> Result<RowIter> {
    let told = Told::shipped(told)?;
    if told.is_empty() {
        return Ok(rows);
    }
    let columns: Vec<usize> = told.iter().map(|t| t.column).collect::<BTreeSet<usize>>().into_iter().collect();
    Ok(Box::new(Judged { rows, told, columns, db: db.clone(), ready: VecDeque::new(), done: false }))
}

/// Rows judged a chunk at a time.
struct Judged {
    rows: RowIter,
    told: Vec<Told>,
    columns: Vec<usize>,
    db: Db,
    ready: VecDeque<Row>,
    done: bool,
}

impl Judged {
    /// Reads the next chunk of rows and keeps those every filter keeps.
    fn judged(&mut self) -> Result<()> {
        let mut chunk = Vec::with_capacity(BATCH_ROWS);
        while chunk.len() < BATCH_ROWS {
            match self.rows.next() {
                Some(row) => chunk.push(row?),
                None => {
                    self.done = true;
                    break;
                }
            }
        }
        let batches = gathered(Box::new(chunk.clone().into_iter().map(Ok)), &self.columns);
        let mut at = 0_usize;
        for kept in runtime::applied(batches, self.told.clone(), &self.columns, (&self.db, false)) {
            let (batch, rows) = kept?;
            for place in sel::places_of(rows, batch.rows) {
                if let Some(row) = chunk.get_mut(at.saturating_add(place)) {
                    self.ready.push_back(std::mem::take(row));
                }
            }
            at = at.saturating_add(batch.rows);
        }
        Ok(())
    }
}

impl Iterator for Judged {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Result<Row>> {
        while self.ready.is_empty() && !self.done {
            if let Err(e) = self.judged() {
                self.done = true;
                return Some(Err(e));
            }
        }
        self.ready.pop_front().map(Ok)
    }
}
