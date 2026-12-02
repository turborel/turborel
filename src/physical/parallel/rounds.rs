//! \[DESIGN\] (RULES.md D1580, D1518) What a nearest read whose index
//! searches the k nearest in rounds costs in parts, on this node's threads
//! and spread over members. Its parts are the lists of a round, a list a
//! morsel, so what they share is the work of its lists, each entry
//! measured and, of a filter asked as the index searches, its row fetched
//! and checked. The rows of its table, which the degree of another part is
//! of, say nothing of that work.
//!
//! A round on this node's threads costs besides its start, its threads
//! woken, every part ordering the lists anew and the asker gathering the
//! candidates (`ROUND_START`). So a read is cut into parts only where the
//! work its threads take off the statement's thread outweighs that, and a
//! read of a few short lists, as most are, stays whole. Spread, it weighs
//! its work against its rows given back and its links as any part does
//! (`spread.rs`), each list a morsel.

use super::spread::{OPENED_MORSELS, ROW_RETURNED};
use crate::db::State;
use crate::index::Round;
use crate::logical::Strategy;
use crate::physical::NearestRead;
use crate::settings::EXECUTOR_PARALLEL_MIN_ROWS;
use crate::storage::{DEFAULT_FETCH_COST, cost_of};

/// \[DESIGN\] What an entry of a list costs a part to measure, in rows read
/// of a scan, the cost model's unit. MEASURED_ENTRY_COST_PLACEHOLDER
pub(in crate::physical) const ENTRY_COST: f64 = 1.0;

/// \[DESIGN\] What a round of a read in rounds costs to start on this
/// node's threads, in rows read. MEASURED_ROUND_START_PLACEHOLDER
pub(in crate::physical) const ROUND_START: f64 = 1.0;

/// The first round of `read`, if its index searches it in rounds.
pub(super) fn round_of(db: &State, read: &NearestRead) -> Option<Round> {
    if !read.in_rounds() {
        return None;
    }
    db.index_of(&read.index).ok()?.nearest_round(read.position, &read.cut_approximation()?)
}

/// What the parts of `read`'s round `round` share, in rows read: each
/// entry of its lists measured, and of a filter asked as the index
/// searches, each entry's row fetched besides.
fn work(db: &State, read: &NearestRead, round: Round) -> f64 {
    let filtered = read.condition.is_some() && read.approximate.as_ref().is_some_and(|a| a.strategy == Strategy::In);
    let fetch = if filtered { db.storage_of(&read.table).map_or(DEFAULT_FETCH_COST, |s| s.fetch_cost(read.columns.len())) } else { 0.0 };
    cost_of(round.entries) * (ENTRY_COST + fetch)
}

/// The threads a read in rounds runs on, of `degree` the settings give. It
/// is no more than the lists of its first round, and one unless its
/// threads take more work off the statement's thread than a round costs
/// to start. EXECUTOR.PARALLEL_MIN_ROWS of 0 reads every part on workers,
/// such a read among them. A read whose index searches it in no rounds
/// keeps `degree`.
pub(super) fn degree(db: &State, read: &NearestRead, degree: usize) -> usize {
    let Some(round) = round_of(db, read) else { return degree };
    let threads = degree.min(round.lists).max(1);
    let forced = db.settings.count(EXECUTOR_PARALLEL_MIN_ROWS) == 0;
    if forced || saves(work(db, read, round), threads) { threads } else { 1 }
}

/// Whether `threads` threads sharing `work` take more of it off the
/// statement's thread than a round costs to start.
fn saves(work: f64, threads: usize) -> bool {
    threads > 1 && work - work / cost_of(threads) > ROUND_START
}

/// The morsels of a read in rounds whose first round is `round`, and what
/// they share, take back and cost to open on members, a morsel taken back
/// costing `trips` (`spread.rs`). Each list is a morsel giving back the
/// rows the read asks at most, and the read's opening costs its links as
/// any part's does.
pub(super) fn costs_of(db: &State, (read, round): (&NearestRead, Round), trips: f64) -> (usize, (f64, f64, f64)) {
    (round.lists, costs(work(db, read, round), (read.first, round.lists), trips))
}

/// What the parts of a read in rounds share, take back and cost to open on
/// members, of `work` shared, `first` rows asked of each of `lists` lists,
/// and a morsel taken back costing `trips`.
fn costs(work: f64, (first, lists): (usize, usize), trips: f64) -> (f64, f64, f64) {
    let given = cost_of(first.saturating_mul(lists)).max(1.0_f64) * ROW_RETURNED + cost_of(lists) * trips;
    (work, given, trips * OPENED_MORSELS)
}

// Unit tests of what a read in rounds is worth (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
