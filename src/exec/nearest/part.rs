//! \[DESIGN\] (RULES.md D1579) A nearest read in parts. The index cuts the
//! candidates of its search into parts in an order every member of a
//! replica group shares (`Index::nearest_cuts`), and each part is read as
//! the whole read is, its own candidates best first and its own threshold
//! of the rows asked, so its rows are the best of its candidates and those
//! tied with the last. The best rows of all the parts are then the best of
//! the whole. Only the last part reads the rows of null distance its
//! candidates leave out, as the whole read does once its candidates are too
//! few, and the sort above takes them only if they are needed. Each row is
//! followed by its row's id, so the rows of the parts are put in one order
//! by distance and then row wherever they were read
//! (`exec/parallel/nearest.rs`).
//!
//! A part whose index gives no candidates, or whose threshold cannot be
//! held, fails with `declined`, and the read is then run alone, as it
//! would scan its table in that case.

use std::sync::Arc;

use super::approx::approximate_part;
use super::threshold::Threshold;
use super::walked::Walked;
use super::{Search, slotted_measure};
use crate::catalog::IndexDesc;
use crate::error::{Code, Result, SqlError};
use crate::exec::entries::Reading;
use crate::exec::{Db, RowIter, Runner, Subqueries, broken};
use crate::index::Probe;
use crate::physical::NearestRead;
use crate::storage::Condition;
use crate::txn::{TxId, checked};

/// \[DESIGN\] What a part that cannot be read in parts says, which makes
/// its read run alone. No reader of a statement's rows sees it.
const PART_DECLINED: &str = "[DESIGN] a part of a nearest read cannot be read apart";

/// The error of a part that declines.
pub(super) fn declined() -> SqlError {
    SqlError::new(Code::Api, PART_DECLINED)
}

/// Whether `e` is a part's declining, here or on a member, whose error
/// comes back by its message and SQLCODE (`parts/wire.rs`). Its message is
/// as `SqlError::new` keeps it, its tag taken off.
pub(in crate::exec) fn is_declined(e: &SqlError) -> bool {
    let declined = declined();
    e.code == declined.code && e.msg == declined.msg
}

/// \[DESIGN\] (RULES.md D1579, D1584) Which candidates a part of a nearest
/// read reads.
pub(in crate::exec) enum Asked<'c> {
    /// Part n of its index's search cut at the cuts.
    Cut(&'c [Vec<u8>], usize),
    /// Share n of one whole walk of its index's graph.
    Share(&'c Walked, usize),
}

/// \[DESIGN\] (RULES.md D1579) The rows of the part `asked` of `read`, as
/// `tx` sees them, each followed by its row's id. A certified read is not
/// cut into shares of a walk, and declines one.
///
/// # Errors
///
/// As the whole read's, and `declined` of a part that cannot be read so.
pub(in crate::exec) fn part(read: NearestRead, db: &Db, tx: TxId, asked: Asked<'_>) -> Result<RowIter> {
    if let Some(stop) = db.tx.stop_of(tx) {
        stop.check()?;
    }
    let storage = Arc::clone(db.storage_of(&read.table)?);
    let read = slotted_measure(read, db)?;
    let Some(mut query) = read.query() else { return Err(broken("a nearest read has no constant distance operand")) };
    if read.approximate.is_some() {
        return approximate_part(&read, &*storage, db, (tx, query), asked);
    }
    let Asked::Cut(cuts, n) = asked else { return Err(declined()) };
    let runner = Runner::new(db, tx);
    if read.descending && query.function.0.ranks() {
        query.statistics = runner.ranking_statistics(&read.index)?;
    }
    let Some(threshold) = Threshold::new(read.first, db).map(|t| t.negated(read.descending)) else { return Err(declined()) };
    let index = Arc::clone(db.index_of(&read.index)?);
    let key = db.catalog.index(&read.index).map(IndexDesc::key_shape).ok_or_else(|| broken("a nearest index has no definition"))?;
    storage.read_by_condition(tx, &Condition { columns: Vec::new(), probe: Probe::All })?;
    let projection = index.key_projection();
    let Some(entries) = Arc::clone(&index).nearest_part(&query, &db.memory, None, (cuts, n))? else { return Err(declined()) };
    let reading = Reading::of(&key, Some(&read.columns), projection);
    let entries = Box::new(checked(crate::index::used(entries, db.uses_of(&read.index)), db.tx.stop_of(tx)));
    let (ended, tail, tailing, ided) = (false, None, n == cuts.len(), true);
    Ok(Box::new(Search { read, storage, key, reading, entries, threshold, runner, db: db.clone(), tx, ended, tail, tailing, ided }))
}
