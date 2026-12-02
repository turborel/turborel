//! \[DESIGN\] (RULES.md D1580, D1518) What a nearest read whose index
//! searches the k nearest in rounds costs in parts, on this node's threads
//! and spread over members. Its parts are the lists of a round, a list a
//! morsel, so what they share is the work of its lists, each entry
//! measured and, of a filter asked as the index searches, its row fetched
//! and checked. The rows of its table, which the degree of another part is
//! of, say nothing of that work.
//!
//! A filter keeping a share `s` of the rows has the serial search scan
//! lists until it took as many entries as its first lists held, so about
//! `1/s` times them, and the rounds double the lists they read until they
//! cover those, in `1 + ⌈log2(1/s)⌉` rounds.
//!
//! Each list read as a part costs, beyond its entries, its part's start
//! (`LIST_PART_COST`), wherever it runs. Read on this node's threads alone,
//! the parts measured slower than the read alone at every size, so a read
//! in rounds is cut into parts only to spread. Spread over members it runs
//! about `SPREAD_SPEEDUP` times faster, its work and its parts' starts
//! shared, besides its links, each round's opening and each list's trips
//! and rows given back. So it spreads only where its work `W`, its lists
//! `n`, parts' start `p`, speedup `T` and links `L` give `W·(T−1) > n·p +
//! T·L`, and then over the members `spread.rs` counts.

use super::super::Plan;
use super::spread::{OPENED_MORSELS, ROW_RETURNED, members};
use crate::db::State;
use crate::index::Round;
use crate::logical::Strategy;
use crate::physical::NearestRead;
use crate::settings::EXECUTOR_PARALLEL_MIN_ROWS;
use crate::storage::cost_of;

/// \[DESIGN\] What an entry of a list costs to measure, in rows read of a
/// scan, the cost model's unit, past what each dimension of its vector
/// adds (`ENTRY_DIMS`). Unfiltered reads of an index of 1,000 lists of
/// 1,000 entries of 8 dimensions, probing 6 to 192 lists, took 41.5 ns an
/// entry more for each entry more, and those of 223 lists of 224 entries
/// of 256 dimensions, probing 6 and 48, 139 ns, where a whole scan of the
/// table of 8 dimensions took 55.4 ns a row. So an entry costs 0.749 rows
/// read at 8 dimensions and 2.51 at 256, 0.69 and a 141st of a row for
/// each dimension.
pub(in crate::physical) const ENTRY_COST: f64 = 0.69;

/// \[DESIGN\] The dimensions of an entry's vector that cost a row read to
/// measure, as `ENTRY_COST` says.
pub(in crate::physical) const ENTRY_DIMS: f64 = 141.0;

/// \[DESIGN\] What an entry of a list costs besides of a filter asked as
/// the index searches, its row fetched and the condition evaluated, in
/// rows read. Reads filtered so took 0.892 to 0.927 µs an entry, 0.895 the
/// middle one, 16.2 rows read, of which measuring is 0.75.
pub(in crate::physical) const FILTERED_ENTRY_COST: f64 = 15.4;

/// \[DESIGN\] What a list read as a part of a round costs beyond its
/// entries, in rows read, for its part's start, the lists ordered by their
/// centroids again, and its candidates handed to the asker. Unfiltered
/// reads in parts on two threads took twice their time less the read
/// alone's, over their lists, 160 to 220 µs a list, 165 µs the middle
/// one, about 3,000 rows read.
pub(in crate::physical) const LIST_PART_COST: f64 = 3_000.0;

/// \[DESIGN\] How many times faster a read in rounds runs spread over two
/// members of two threads each than alone, where its parts' starts and
/// links are a small share of it. Such reads, of 0.94 and 1.0 s alone,
/// took 2.02 and 2.08 times less spread.
pub(in crate::physical) const SPREAD_SPEEDUP: f64 = 2.0;

/// The first round of `read`, if its index searches it in rounds.
pub(super) fn round_of(db: &State, read: &NearestRead) -> Option<Round> {
    if !read.in_rounds() {
        return None;
    }
    db.index_of(&read.index).ok()?.nearest_round(read.position, &read.cut_approximation()?)
}

/// The share of the rows a filter asked as `read`'s index searches keeps,
/// or none of a read so filtered by nothing.
fn kept(read: &NearestRead) -> Option<f64> {
    let plan = read.approximate.as_ref().filter(|a| a.strategy == Strategy::In && read.condition.is_some())?;
    Some(plan.selectivity.clamp(f64::MIN_POSITIVE, 1.0_f64))
}

/// What a read whose first round is `round`, its filter keeping `kept`
/// if any, reads in all, its work in rows read, its lists and its rounds.
fn read_in_all(round: Round, kept: Option<f64>) -> (f64, usize, usize) {
    let widened = |n: usize, most: usize| kept.map_or(n, |s| crate::physical::parallel::rows_of(cost_of(n) / s).min(most).max(n));
    let (entries, lists) = (widened(round.entries, round.live), widened(round.lists, round.all));
    let each = ENTRY_COST + cost_of(round.dims) / ENTRY_DIMS + kept.map_or(0.0_f64, |_| FILTERED_ENTRY_COST);
    let mut rounds = 1_usize;
    let mut read = round.lists.max(1);
    while read < lists {
        read = read.saturating_mul(2);
        rounds = rounds.saturating_add(1);
    }
    (cost_of(entries) * each, lists, rounds)
}

/// Whether a read of work `work` over `lists` lists in `rounds` rounds,
/// `first` rows asked of each list, gains spread, its links costing
/// `trips` a morsel, where `W·(T−1) > n·p + T·L` as the module says.
fn gains(work: f64, (lists, rounds, first): (usize, usize, usize), trips: f64) -> bool {
    let links = cost_of(rounds) * trips * OPENED_MORSELS + cost_of(lists) * (trips + cost_of(first) * ROW_RETURNED);
    work * (SPREAD_SPEEDUP - 1.0_f64) > cost_of(lists) * LIST_PART_COST + SPREAD_SPEEDUP * links
}

/// Whether EXECUTOR.PARALLEL_MIN_ROWS of 0 asks every part be read on
/// workers and members, a read in rounds among them.
fn forced(db: &State) -> bool {
    db.settings.count(EXECUTOR_PARALLEL_MIN_ROWS) == 0
}

/// The threads the read in rounds `read`, the part `plan` reading `rows`
/// rows, runs on, of `degree` the settings give. It keeps them only to
/// spread, or as EXECUTOR.PARALLEL_MIN_ROWS of 0 asks, no more than the
/// lists of its first round, and is read alone otherwise. A read whose
/// index searches it in no rounds keeps `degree`.
pub(super) fn degree(db: &State, (plan, read): (&Plan, &NearestRead), (rows, degree): (usize, usize)) -> usize {
    let Some(round) = round_of(db, read) else { return degree };
    let threads = degree.min(round.lists).max(1);
    if forced(db) || members(db, plan, (rows, threads)).members > 0 { threads } else { 1 }
}

/// The morsels of a read in rounds whose first round is `round`, and what
/// they share, take back and cost to open on members, a morsel taken back
/// costing `trips` (`spread.rs`). Each list is a morsel giving back the
/// rows the read asks at most, and the read's opening costs its links as
/// any part's does. A read that gains nothing spread shares nothing, so
/// it is worth no member, unless EXECUTOR.PARALLEL_MIN_ROWS of 0 asks it
/// spread.
pub(super) fn costs_of(db: &State, (read, round): (&NearestRead, Round), trips: f64) -> (usize, (f64, f64, f64)) {
    let shared = if forced(db) { read_in_all(round, kept(read)).0 } else { shared(round, (kept(read), read.first), trips) };
    (round.lists, costs(shared, (read.first, round.lists), trips))
}

/// The work a read whose first round is `round` shares spread, its filter
/// keeping `kept` if any and `first` rows asked, a morsel taken back
/// costing `trips`: all of it if it gains spread, else none.
fn shared(round: Round, (kept, first): (Option<f64>, usize), trips: f64) -> f64 {
    let (work, lists, rounds) = read_in_all(round, kept);
    if gains(work, (lists, rounds, first), trips) { work } else { 0.0_f64 }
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
