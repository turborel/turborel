//! Unit tests of what a nearest read cut into shares of one whole walk
//! costs spread (RULES.md D1518, D1584, R-TEST-1).

use super::super::{OPENED_MORSELS, room, taken};
use super::{Walk, costs, parts};

/// A level of a descent, PLANNER.INDEX_DESCENT_COST's default.
const DESCENT: f64 = crate::physical::DEFAULT_INDEX_DESCENT;
/// A fetch by row id of a page held, the default.
const FETCH: f64 = crate::storage::DEFAULT_FETCH_COST;
/// A morsel taken back, EXECUTOR.SPREAD_MORSEL_COST's default.
const TRIPS: f64 = 700.0_f64;

/// The members of `asked` a part of costs `costs` and `morsels` morsels
/// spreads to, on `degree` threads here and `workers` on each member.
fn bounded(asked: usize, costs: (f64, f64, f64), (morsels, degree, workers): (usize, usize, usize)) -> usize {
    taken(asked, (&[], workers), room(costs, (morsels, degree)))
}

/// The members a read walked as `walk`, `first` rows asked, of `morsels`
/// morsels, is worth of two asked, on two threads here and two a member.
fn worth(walk: Walk, (fetch, descent, trips): (f64, f64, f64), (first, morsels): (usize, usize)) -> usize {
    bounded(2, costs(walk, (fetch, descent, trips), (first, morsels)), (morsels, 2, 2))
}

/// Verifies: [DESIGN] RULES.md D1584, D1518. A graph whose walk gives the
/// rows asked alone, as an HNSW index of no codec does, is not spread, its
/// members' walks outweighing the fetches it shares, even with links that
/// cost nothing. With its walk priced at nothing too it spreads to both.
#[test]
fn a_walk_giving_the_rows_asked_does_not_spread_by_cost() {
    let walk = Walk { expanded: 64, given: 10 };
    assert_eq!(worth(walk, (FETCH, DESCENT, TRIPS), (10, 10)), 0, "links of their default cost");
    assert_eq!(worth(walk, (FETCH, DESCENT, 0.0_f64), (10, 10)), 0, "links costing nothing");
    assert_eq!(worth(walk, (FETCH, 0.0_f64, 0.0_f64), (10, 10)), 2, "a walk and links costing nothing");
}

/// Verifies: [DESIGN] RULES.md D1584, D1518. A walk giving its whole list
/// to re-rank, each a fetch of a page the pool missed, shares more than
/// its members' walks and links cost, and spreads on eight threads a node,
/// while the same of fetches the pool holds does not.
#[test]
fn a_walk_giving_many_candidates_to_re_rank_may_spread() {
    let walk = Walk { expanded: 10_000, given: 10_000 };
    let costs_of = |fetch: f64| costs(walk, (fetch, DESCENT, TRIPS), (10, 100));
    let missed = costs_of(63.4_f64);
    assert_eq!(missed.2, TRIPS * OPENED_MORSELS + DESCENT * 10_000.0_f64, "the walk is a member's opening");
    assert_eq!(missed.1, 1_000.0_f64 + 100.0_f64 * TRIPS, "the rows given back are those asked of each morsel");
    assert_eq!(bounded(4, missed, (100, 8, 8)), 4);
    assert_eq!(bounded(4, costs_of(FETCH), (100, 8, 8)), 0);
}

/// Verifies: [DESIGN] RULES.md D1584. The rows given back are no more than
/// the candidates, whatever the morsels ask, and a read is cut into no
/// more parts than its walk gives candidates.
#[test]
fn a_walk_gives_back_and_is_cut_no_more_than_its_candidates() {
    let walk = Walk { expanded: 64, given: 12 };
    assert_eq!(costs(walk, (FETCH, DESCENT, 0.0_f64), (10, 6)).1, 12.0_f64);
    assert_eq!(costs(walk, (FETCH, DESCENT, 0.0_f64), (1, 6)).1, 6.0_f64);
    assert_eq!(parts(walk, 64, 3_000.0_f64), 12);
    assert_eq!(parts(walk, 1_000, 3_000.0_f64), 3);
    assert_eq!(parts(walk, 0, 3.0_f64), 3, "a morsel of no rows is of one");
}
