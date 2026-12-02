use super::super::spread::OPENED_MORSELS;
use super::{ROUND_START, costs, saves};

/// A morsel taken back, EXECUTOR.SPREAD_MORSEL_COST's default.
const TRIPS: f64 = 700.0_f64;

/// Verifies: [DESIGN] RULES.md D1580 (MC/DC). A read in rounds runs on
/// threads only if it has two or more and they take more work off the
/// statement's thread than a round costs to start. Two threads sharing
/// work a little over twice the start take off a little over one start,
/// and run; a little under twice takes off less, so the work decides. Work
/// a hundred times the start on one thread does not run on threads, so the
/// threads decide.
#[test]
fn a_read_in_rounds_runs_on_threads_only_past_a_round_start() {
    assert!(saves(2.1_f64 * ROUND_START, 2), "a little more than a start taken off");
    assert!(!saves(1.9_f64 * ROUND_START, 2), "a little less than a start taken off");
    assert!(!saves(100.0_f64 * ROUND_START, 1), "one thread");
    assert!(saves(1.6_f64 * ROUND_START, 4), "four threads take off three quarters");
}

/// Verifies: [DESIGN] RULES.md D1580, D1518. A read in rounds spread
/// shares its lists' work, gives back the rows it asks of each list and a
/// link's trips for each, and opens as any part does.
#[test]
fn a_read_in_rounds_weighs_its_lists_work_against_its_links() {
    let (work, given, opened) = costs(50_000.0_f64, (7, 6), TRIPS);
    assert_eq!(work, 50_000.0_f64);
    assert_eq!(given, 42.0_f64 + 6.0_f64 * TRIPS);
    assert_eq!(opened, TRIPS * OPENED_MORSELS);
    assert_eq!(costs(1.0_f64, (0, 3), 0.0_f64).1, 1.0_f64, "at least one row given back");
}
