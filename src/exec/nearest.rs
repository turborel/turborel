//! The rows of a nearest read (RULES.md D15, D29, D38, D44, D85, D87). The
//! index gives its candidates best first, and each is judged of the row
//! the transaction sees. The read stops only at a candidate whose bound is
//! strictly past the threshold, so rows tied in distance are all given,
//! and the sort above the read orders them. An index that gives no
//! candidates for the query, or a threshold past the work area's ceiling,
//! makes the read a scan of the table before any row is given. An
//! approximate index's read is `nearest/approx.rs` (D94).

mod approx;
mod part;
mod rounds;
mod threshold;
mod walked;

pub(in crate::exec) use approx::cut_query;
pub(in crate::exec) use part::{Asked, is_declined, part};
pub(in crate::exec) use rounds::{Candidate, candidate_of, gathered, round_part, rounds_of};
pub(in crate::exec) use walked::Walked;

use std::sync::Arc;

use super::entries::{Reading, fetch};
use super::{RowIter, Runner, Subqueries, broken, eval, eval_cond, failed};
use crate::catalog::{IndexDesc, KeyShape};
use crate::error::Result;
use crate::exec::Db;
use crate::index::{Key, NeighbourEntries, Probe};
use crate::logical::{Truth, filled_expr};
use crate::physical::{NearestRead, Plan};
use crate::storage::{Condition, Row, RowId, TableStorage};
use crate::txn::{TxId, checked};
use crate::value::Value;
use threshold::Threshold;

#[inline(never)]
pub(super) fn nearest(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::Nearest(read) = plan else { return failed(broken("a nearest read is not one")) };
    match open(*read, db, tx) {
        Ok(rows) => rows,
        Err(error) => failed(error),
    }
}

/// `read`, the distance operand of its measure, a slot of a kept plan,
/// given its statement's value (RULES.md D610).
pub(in crate::exec) fn slotted_measure(mut read: NearestRead, db: &Db) -> Result<NearestRead> {
    if let Some(slots) = db.slots() {
        read.measure = filled_expr(read.measure, slots)?;
    }
    Ok(read)
}

fn open(read: NearestRead, db: &Db, tx: TxId) -> Result<RowIter> {
    if let Some(stop) = db.tx.stop_of(tx) {
        stop.check()?;
    }
    let storage = Arc::clone(db.storage_of(&read.table)?);
    let read = slotted_measure(read, db)?;
    let Some(mut query) = read.query() else { return Err(broken("a nearest read has no constant distance operand")) };
    // A score's bounds and its calls read one snapshot (D87).
    if read.approximate.is_some() {
        return approx::approximate(read, storage, db, (tx, query));
    }
    let runner = Runner::new(db, tx);
    if read.descending && query.function.0.ranks() {
        query.statistics = runner.ranking_statistics(&read.index)?;
    }
    let Some(threshold) = Threshold::new(read.first, db).map(|t| t.negated(read.descending)) else {
        return Ok(scanned(read, storage, db, tx, (false, false)));
    };
    let index = Arc::clone(db.index_of(&read.index)?);
    let key = db.catalog.index(&read.index).map(IndexDesc::key_shape).ok_or_else(|| broken("a nearest index has no definition"))?;
    storage.read_by_condition(tx, &Condition { columns: Vec::new(), probe: Probe::All })?;
    let projection = index.key_projection();
    let Some(entries) = index.nearest(&query, &db.memory)? else { return Ok(scanned(read, storage, db, tx, (false, false))) };
    let reading = Reading::of(&key, Some(&read.columns), projection);
    // Counted as the index's search (RULES.md D522). Each entry is read
    // only while the statement is not canceled, and so each row, as the
    // search reads entries alone, and its tail is a scan checked so.
    let entries = Box::new(checked(crate::index::used(entries, db.uses_of(&read.index)), db.tx.stop_of(tx)));
    let (ended, tail, tailing, ided) = (false, None, true, false);
    Ok(Box::new(Search { read, storage, key, reading, entries, threshold, runner, db: db.clone(), tx, ended, tail, tailing, ided }))
}

/// The rows of a scan of `read`'s table, each judged by its condition and
/// measured as it is pulled. Of `nulls`, they are only those whose
/// distance is null, the rows left once the index's candidates are all
/// read. Of `ided`, each is followed by its row's id (RULES.md D1579).
/// Each row of the table is read only while the statement is not
/// canceled.
fn scanned(read: NearestRead, storage: Arc<dyn TableStorage>, db: &Db, tx: TxId, (nulls, ided): (bool, bool)) -> RowIter {
    let runner = Runner::new(db, tx);
    let entries = checked(storage.scan(tx, &read.columns), db.tx.stop_of(tx));
    Box::new(entries.filter_map(move |entry| {
        entry
            .and_then(|(id, row)| Ok(measured(&read, (id, row), &runner)?.map(|row| (id, row))))
            .and_then(|row| {
                let Some((id, mut row)) = row else { return Ok(None) };
                let distance = row.last().ok_or_else(|| broken("a nearest row has no distance"))?;
                if nulls && !distance.is_null() {
                    return Ok(None);
                }
                if ided {
                    row.push(crate::storage::located(id));
                }
                Ok(Some(row))
            })
            .transpose()
    }))
}

fn measured(read: &NearestRead, (id, mut row): (RowId, Row), runner: &Runner) -> Result<Option<Row>> {
    if read.located {
        row.push(crate::storage::located(id));
    }
    if let Some(condition) = &read.condition {
        let truth = eval_cond(condition, &row, runner)?;
        if truth != Truth::True {
            return Ok(None);
        }
    }
    let distance = eval(&read.measure, &row, runner)?;
    row.push(distance);
    Ok(Some(row))
}

struct Search {
    read: NearestRead,
    storage: Arc<dyn TableStorage>,
    key: KeyShape,
    reading: Reading,
    entries: NeighbourEntries,
    threshold: Threshold,
    runner: Runner,
    db: Db,
    tx: TxId,
    ended: bool,
    tail: Option<RowIter>,
    /// Whether the rows of null distance follow its candidates if they are
    /// too few. A part's but the last's never do (RULES.md D1579).
    tailing: bool,
    /// Whether each row is followed by its row's id, as a part's are.
    ided: bool,
}

impl Search {
    fn candidate(&mut self, key: &Key, id: RowId) -> Result<Option<Row>> {
        let Some(entry) = fetch(&*self.storage, &self.key, &mut self.reading, (self.tx, id), key)? else { return Ok(None) };
        let Some(mut row) = measured(&self.read, entry, &self.runner)? else { return Ok(None) };
        match row.last() {
            Some(Value::Null) => Ok(None),
            Some(Value::Approx(distance)) => {
                // A score's bound is of its negation (`NearestQuery`).
                self.threshold.add(if self.read.descending { -*distance } else { *distance })?;
                if self.ided {
                    row.push(crate::storage::located(id));
                }
                Ok(Some(row))
            }
            Some(_) | None => Err(broken("a nearest distance is neither DOUBLE PRECISION nor NULL")),
        }
    }

    fn exhausted(&mut self) -> Option<Result<Row>> {
        self.ended = true;
        if self.tailing && !self.threshold.full() {
            self.tail = Some(scanned(self.read.clone(), Arc::clone(&self.storage), &self.db, self.tx, (true, self.ided)));
        }
        self.tail.as_mut().and_then(Iterator::next)
    }
}

impl Iterator for Search {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.ended {
            return self.tail.as_mut().and_then(Iterator::next);
        }
        loop {
            let Some(entry) = self.entries.next() else { return self.exhausted() };
            let outcome = entry.and_then(|(bound, key, id)| {
                if self.threshold.beyond(self.read.bound(bound))? {
                    self.ended = true;
                    return Ok(None);
                }
                self.candidate(&key, id)
            });
            match outcome {
                Ok(Some(row)) => return Some(Ok(row)),
                Ok(None) => {
                    if self.ended {
                        return None;
                    }
                }
                Err(error) => {
                    self.ended = true;
                    return Some(Err(error));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
