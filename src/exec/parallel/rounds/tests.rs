//! Unit tests of the candidates a nearest read in rounds holds between
//! its rounds (RULES.md D1580, R-TEST-1).

use std::sync::Arc;

use super::{CANDIDATE_BYTES, Gathered};
use crate::memory::MemoryBudget;

/// The candidates, as (distance, row, list's place), held of `budget`.
fn held(budget: &Arc<MemoryBudget>, candidates: &[(f32, u64, usize)]) -> Gathered {
    Gathered { candidates: candidates.to_vec(), tallies: Vec::new(), held: budget.reserve(0, "held").unwrap() }
}

/// Verifies: [DESIGN] RULES.md D1580 (MC/DC of a candidate kept). A
/// candidate is kept only if its list comes before the stop and it is of
/// the W least by distance and then row. One of the list at the stop is
/// dropped though it is nearest, one tied in distance goes by its row, and
/// cut to more than it holds keeps every one of the lists before.
#[test]
fn the_least_of_the_lists_before_the_stop_are_kept() {
    let budget = MemoryBudget::new(usize::MAX);
    let candidates = [(0.5, 9, 2), (1.0, 4, 0), (1.0, 3, 1), (2.0, 1, 0), (3.0, 7, 1)];
    let mut gathered = held(&budget, &candidates);
    assert!(gathered.cut(2, 2));
    assert_eq!(gathered.candidates, [(1.0, 3, 1), (1.0, 4, 0)], "the list at the stop dropped, a tie by row");
    let mut all = held(&budget, &candidates);
    assert!(all.cut(10, 2));
    assert_eq!(all.candidates.len(), 4, "every one before the stop");
    let mut between = held(&budget, &candidates);
    assert!(between.cut(1, usize::MAX));
    assert_eq!(between.candidates, [(0.5, 9, 2)], "between rounds every list read comes before the stop");
}

/// Verifies: [DESIGN] RULES.md D1580, D38. Candidates whose memory the
/// budget refuses are not held, and the read is run alone.
#[test]
fn candidates_beyond_the_budget_are_refused() {
    let budget = MemoryBudget::new(CANDIDATE_BYTES);
    let candidates = [(1.0, 1, 0), (2.0, 2, 0)];
    assert!(held(&budget, &candidates).cut(1, usize::MAX), "one candidate fits");
    assert!(!held(&budget, &candidates).cut(2, usize::MAX), "two do not");
}
