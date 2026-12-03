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
//! Read on this node's threads alone, the parts measured slower than the
//! read alone at every size, up to reads of a second, so a read in rounds
//! is cut into parts only to spread. Spread over members its work runs
//! about `SPREAD_SPEEDUP` times faster, though the rounds of a filter read
//! `READ_AGAIN` times the entries the serial search reads, as their last
//! round reads past its stop, unless they read every list. Each round is a
//! pipeline of its own, costing its start (`ROUND_COST`) and its opening
//! on the members, and each list a morsel's trips and the rows it gives
//! back. So with work `W`, read again `R` times, speedup `T`, rounds `r`
//! and lists `n`, it spreads only where `W·(1 − R/T)` outweighs
//! `r·(ROUND_COST + opening) + n·(trips + rows)`, and then over the members
//! `spread.rs` counts.

use super::super::Plan;
use super::spread::{OPENED_MORSELS, ROW_RETURNED, members};
use crate::db::State;
use crate::index::{Coded, Round};
use crate::logical::Strategy;
use crate::physical::NearestRead;
use crate::settings::EXECUTOR_PARALLEL_MIN_ROWS;
use crate::storage::cost_of;

/// \[DESIGN\] What an entry of a list costs to measure, in rows read of a
/// scan, the cost model's unit, by how the list holds it, as `(base, each
/// dimension, least)`, so an entry of `d` dimensions costs `base + d·each`
/// and no less than `least`. Unfiltered reads probing every one of 50
/// lists, of tables of 10,000, 20,000 and 40,000 rows, so of exactly that
/// many entries, gave each entry's time as their slope, straight in the
/// entries at every point, where a whole scan took 55.4 ns a row. A full
/// vector took 40.4, 41.4, 62.2, 95.5 and 169.3 ns at 8, 32, 64, 128 and
/// 256 dimensions, a line from 32 dimensions up and no less below, so 0.437
/// rows and a 98th of a row a dimension, at least 0.738. Its reads at 768
/// dimensions were held by the cache, not their measuring, so they say
/// nothing of it.
pub(in crate::physical) const FULL_ENTRY: (f64, f64, f64) = (0.437, 0.010_2, 0.738);

/// \[DESIGN\] What an entry of SQ8's code costs to measure, as
/// `FULL_ENTRY` says. It took 49.5, 122.6 and 293.3 ns at 64, 256 and 768
/// dimensions, a line within 6% of each.
pub(in crate::physical) const SCALAR_ENTRY: (f64, f64, f64) = (0.551, 0.006_21, 0.0);

/// \[DESIGN\] What an entry of PQ's code costs to measure, as `FULL_ENTRY`
/// says. It took 105.3, 366.0 and 1,088.4 ns at 64, 256 and 768
/// dimensions, a line within 3% of each.
pub(in crate::physical) const PRODUCT_ENTRY: (f64, f64, f64) = (0.224, 0.025_3, 0.0);

/// \[DESIGN\] What an entry of BQ's code costs to measure, as `FULL_ENTRY`
/// says. It took 405.4, 1,523.5 and 4,264.8 ns at 64, 256 and 768
/// dimensions, a line within 7% of each.
pub(in crate::physical) const BINARY_ENTRY: (f64, f64, f64) = (1.55, 0.098_5, 0.0);

/// \[DESIGN\] What an entry of a list costs besides of a filter asked as
/// the index searches, its row fetched and the condition evaluated, in
/// rows read. Reads filtered so took 0.892 to 0.927 µs an entry, 0.895 the
/// middle one, 16.2 rows read, of which measuring is 0.74.
pub(in crate::physical) const FILTERED_ENTRY_COST: f64 = 15.4;

/// \[DESIGN\] What a round spread costs beyond its work shared, its
/// opening and its lists' links, in rows read, for its pipeline started,
/// its candidates gathered and its kept rows fetched by the asker.
/// Unfiltered reads probing 6 to 48 lists, spread over two members, took
/// half their time alone and their links at EXECUTOR.SPREAD_MORSEL_COST's
/// default plus 7,600 to 37,000 rows read more, 28,000 the middle of the
/// six.
pub(in crate::physical) const ROUND_COST: f64 = 28_000.0;

/// \[DESIGN\] How many times the entries the serial search reads the
/// rounds of a filter read, short of every list, as their last round reads
/// past where the serial search stops. Five filtered reads in parts read
/// 1.18 to 1.33 times their entries alone, 1.26 the middle one.
pub(in crate::physical) const READ_AGAIN: f64 = 1.26;

/// \[DESIGN\] How many times faster a read in rounds runs spread over two
/// members of two threads each than alone, where its rounds' starts and
/// links are a small share of it and it reads every list. Such reads, of 0.94 and 1.0 s alone,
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

/// What an entry of `dims` dimensions, held as `coded`, costs to measure,
/// as `FULL_ENTRY` says.
fn entry_cost(coded: Coded, dims: usize) -> f64 {
    let (base, each, least) = match coded {
        Coded::Full => FULL_ENTRY,
        Coded::Scalar => SCALAR_ENTRY,
        Coded::Product => PRODUCT_ENTRY,
        Coded::Binary => BINARY_ENTRY,
    };
    (base + cost_of(dims) * each).max(least)
}

/// What a read whose first round is `round`, its filter keeping `kept`
/// if any, reads in all, its work in rows read, its lists and its rounds,
/// and how many times its rounds read its entries.
fn read_in_all(round: Round, kept: Option<f64>) -> (f64, usize, usize, f64) {
    let widened = |n: usize, most: usize| kept.map_or(n, |s| crate::physical::parallel::rows_of(cost_of(n) / s).min(most).max(n));
    let (entries, lists) = (widened(round.entries, round.live), widened(round.lists, round.all));
    let each = entry_cost(round.coded, round.dims) + kept.map_or(0.0_f64, |_| FILTERED_ENTRY_COST);
    let mut rounds = 1_usize;
    let mut read = round.lists.max(1);
    while read < lists {
        read = read.saturating_mul(2);
        rounds = rounds.saturating_add(1);
    }
    let again = if kept.is_some() && lists < round.all { READ_AGAIN } else { 1.0_f64 };
    (cost_of(entries) * each, lists, rounds, again)
}

/// Whether a read of work `work`, read `again` times, over `lists` lists
/// in `rounds` rounds, `first` rows asked of each list, gains spread, its
/// links costing `trips` a morsel, as the module says.
fn gains((work, again): (f64, f64), (lists, rounds, first): (usize, usize, usize), trips: f64) -> bool {
    let rounds_cost = cost_of(rounds) * (ROUND_COST + trips * OPENED_MORSELS);
    let lists_cost = cost_of(lists) * (trips + cost_of(first) * ROW_RETURNED);
    work * (1.0_f64 - again / SPREAD_SPEEDUP) > rounds_cost + lists_cost
}

/// Whether EXECUTOR.PARALLEL_MIN_ROWS of 0 asks every part be read on
/// workers and members, a read in rounds among them.
fn forced(db: &State) -> bool {
    db.settings.count(EXECUTOR_PARALLEL_MIN_ROWS) == 0
}

/// The threads the read in rounds `read`, the part `plan` reading `rows`
/// rows, runs on, of `degree` the settings give. It keeps them only to
/// spread, or as EXECUTOR.PARALLEL_MIN_ROWS of 0 asks, no more than the
/// lists of its index, which its rounds may widen to, and is read alone
/// otherwise. A read whose index searches it in no rounds keeps
/// `degree`.
pub(super) fn degree(db: &State, (plan, read): (&Plan, &NearestRead), (rows, degree): (usize, usize)) -> usize {
    let Some(round) = round_of(db, read) else { return degree };
    let threads = degree.min(round.all).max(1);
    if forced(db) || members(db, plan, (rows, threads)).members > 0 { threads } else { 1 }
}

/// The morsels of a read in rounds whose first round is `round`, and what
/// they share, take back and cost to open on members, a morsel taken back
/// costing `trips` (`spread.rs`). Each list is a morsel giving back the
/// rows the read asks at most, the lists it reads in all taken back, and
/// the read's opening costs its links as any part's does. Its rounds may
/// widen to every list of the index where its filter refuses more than
/// estimated, so its morsels are the index's lists, which bound its room.
/// A read that gains nothing spread shares nothing, so it is worth no
/// member, unless EXECUTOR.PARALLEL_MIN_ROWS of 0 asks it spread.
pub(super) fn costs_of(db: &State, (read, round): (&NearestRead, Round), trips: f64) -> (usize, (f64, f64, f64)) {
    let (work, lists, _, _) = read_in_all(round, kept(read));
    let shared = if forced(db) { work } else { shared(round, (kept(read), read.first), trips) };
    (round.all, costs(shared, (read.first, lists), trips))
}

/// The work a read whose first round is `round` shares spread, its filter
/// keeping `kept` if any and `first` rows asked, a morsel taken back
/// costing `trips`: all of it if it gains spread, else none.
fn shared(round: Round, (kept, first): (Option<f64>, usize), trips: f64) -> f64 {
    let (work, lists, rounds, again) = read_in_all(round, kept);
    if gains((work, again), (lists, rounds, first), trips) { work } else { 0.0_f64 }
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
