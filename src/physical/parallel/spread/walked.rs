//! \[DESIGN\] (RULES.md D1584, D1518) What a nearest read cut into shares of
//! one whole walk costs spread. Every node reading its parts walks its
//! index's graph once, whole, as the read alone does, and its morsels then
//! fetch and measure their shares of the candidates the walk gave. So what
//! the parts share is the fetching and measuring of the candidates, each a
//! fetch of a row by its id, and the walk is a cost each member pays before
//! its first morsel, as it pays a part's opening. A walk expands its search
//! list's nodes, each read and its neighbours measured as a descent of an
//! index reads a level and compares its keys, so each costs a level of a
//! descent (PLANNER.INDEX_DESCENT_COST), as the planner prices the walk.
//!
//! The parts are no more than the candidates, and they give back no more
//! rows than the candidates, nor than each the rows the read asks. So a
//! walk that gives few candidates, as a graph whose walk keeps its own
//! distances exact gives the rows asked, has little to share and its
//! members' walks outweigh it, while one that gives many to re-rank by the
//! exact distance, each a fetch, may be worth spreading.

use super::{ROW_RETURNED, bounded};
use crate::db::State;
use crate::index::{WALK_ORDER, Walk};
use crate::physical::NearestRead;
use crate::settings::INDEX_DESCENT_COST;
use crate::storage::cost_of;

/// The whole walk of `read`, if its index cuts it into shares of one.
pub(in crate::physical::parallel) fn walk_of(db: &State, read: &NearestRead) -> Option<Walk> {
    if read.cut != Some(WALK_ORDER) {
        return None;
    }
    db.index_of(&read.index).ok()?.nearest_walk(read.position, &read.cut_approximation()?)
}

/// The members a nearest read whose index walks it as `walk` spreads to,
/// of `asked` asked, its table's `rows` cut into morsels of `morsel_rows`,
/// costing `trips` a morsel to take back, on `degree` threads here and
/// `workers` on each member.
pub(super) fn members(
    db: &State,
    (read, walk): (&NearestRead, Walk),
    (asked, morsel_rows, trips): (usize, usize, f64),
    (degree, workers): (usize, usize),
) -> usize {
    let morsels = parts(walk, morsel_rows, read.rows);
    let fetch = db.storage_of(&read.table).map_or(crate::storage::DEFAULT_FETCH_COST, |s| s.fetch_cost(read.columns.len()));
    let weights = (fetch, db.settings.number(INDEX_DESCENT_COST), trips);
    bounded(asked, costs(walk, weights, (read.first, morsels)), (morsels, degree, workers))
}

/// What the parts of a read walked as `walk` share, take back and cost to
/// open on a member, of a fetch costing `fetch`, a level of a descent
/// `descent` and a morsel taken back `trips`, of `first` rows asked in
/// `morsels` morsels.
fn costs(walk: Walk, (fetch, descent, trips): (f64, f64, f64), (first, morsels): (usize, usize)) -> (f64, f64, f64) {
    let shared = cost_of(walk.given) * fetch;
    let given = cost_of(first.saturating_mul(morsels).min(walk.given)).max(1.0_f64) * ROW_RETURNED + cost_of(morsels) * trips;
    let opened = trips * super::OPENED_MORSELS + descent * cost_of(walk.expanded);
    (shared, given, opened)
}

/// The parts a read of a table of `rows` rows is cut into, a part of
/// `morsel_rows` rows, no more than the candidates `walk` gives.
fn parts(walk: Walk, morsel_rows: usize, rows: f64) -> usize {
    crate::physical::parallel_rows(rows).div_ceil(morsel_rows.max(1)).min(walk.given)
}

// Unit tests of the members a walked read is worth (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
