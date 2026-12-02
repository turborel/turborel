use super::*;

/// A run of `micros` microseconds begun at `last`, that spent `spent`.
fn run(micros: u64, last: i64, spent: Spent) -> Run {
    Run { micros, rows: 1, read: 0, spilled: 0, last, spent }
}

/// Verifies: [DESIGN] RULES.md D2544. A call's bucket holds its time: at
/// least the upper bound of the bucket before and under its own. Bucket 0
/// is of calls under a microsecond, and the last has no upper bound.
#[test]
fn a_call_falls_in_the_bucket_of_its_bounds() {
    assert_eq!([0, 1, 2, 3, 4].map(bucket_of), [0, 1, 2, 2, 3]);
    assert_eq!(bucket_of(33_554_431), 25);
    assert_eq!(bucket_of(33_554_432), 26);
    assert_eq!(bucket_of(u64::MAX), 26);
    assert_eq!(bucket_upper(0), Some(1));
    assert_eq!(bucket_upper(25), Some(33_554_432));
    assert_eq!(bucket_upper(BUCKETS.saturating_sub(1)), None);
    for micros in [0, 1, 7, 8, 999, 1_000_000, 40_000_000] {
        let b = bucket_of(micros);
        let lower = b.checked_sub(1).and_then(bucket_upper).unwrap_or(0);
        assert!(micros >= lower && bucket_upper(b).is_none_or(|upper| micros < upper), "{micros} in {b}");
    }
}

/// Verifies: [DESIGN] RULES.md D2540, D2542, D2544, D2545. A tally sums
/// what its runs spent and counts each in the bucket of its time. It
/// counts the calls that read the CPU clock, and its CPU time is none
/// until one does. Its plan is the latest run's that noted one, and a
/// merge keeps the later of two tallies' plans.
#[test]
fn a_tally_sums_what_its_runs_spent() {
    let text = Arc::new(Text::of("SELECT 1"));
    let mut t = Tally::new(Arc::clone(&text), Arc::from("U"), 0);
    let first = Spent { cpu: None, bytes: (5, 1), pool: (3, 2), waits: [1, 2, 3], plan: 7 };
    t.ran(&run(3, 1, first));
    assert_eq!((t.spent.cpu, t.cpu_calls), (None, 0), "no clock read");
    t.ran(&run(100, 2, Spent { cpu: Some(40), plan: 0, ..first }));
    assert_eq!(t.spent, Spent { cpu: Some(40), bytes: (10, 2), pool: (6, 4), waits: [2, 4, 6], plan: 7 }, "a plan of none keeps it");
    assert_eq!((t.cpu_calls, t.latency[2], t.latency[7]), (1, 1, 1));
    let mut later = Tally::new(text, Arc::from("U"), 0);
    later.ran(&run(100, 9, Spent { plan: 8, ..first }));
    t.merge(&later);
    assert_eq!((t.spent.plan, t.latency[7], t.calls), (8, 2, 3), "the later plan");
    let mut earlier = Tally::new(Arc::new(Text::of("SELECT 1")), Arc::from("U"), 0);
    earlier.ran(&run(1, 0, Spent { plan: 5, ..first }));
    t.merge(&earlier);
    assert_eq!(t.spent.plan, 8, "an earlier plan is not taken");
}
