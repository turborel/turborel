//! Unit tests of when the job that opens a database again once its log
//! failed tries, capped exponential back-off with full jitter (RULES.md
//! D3820, D3825).

use super::*;

/// The waits after `failed` failed tries in a row of a job of `seed`, each
/// try made as soon as it is due.
fn waits(seed: u64, failed: usize) -> Vec<Duration> {
    let start = Instant::now();
    let job = ReopenJob::new(start, seed);
    let mut now = start;
    let mut found = Vec::new();
    for _ in 0..failed {
        assert!(job.due(now, true), "due as noted");
        let next = job.tries.lock().unwrap().at;
        found.push(next.saturating_duration_since(now));
        now = next;
    }
    found
}

/// The ceiling of the wait after the `n`-th failed try in a row, from 1.
fn ceiling(n: usize) -> Duration {
    let doubled = u32::try_from(n.saturating_sub(1)).unwrap_or(u32::MAX).min(31);
    BASE.saturating_mul(2_u32.saturating_pow(doubled)).min(CAP)
}

/// Verifies: [DESIGN] RULES.md D3825. A database owed opening again is
/// tried at once, and not again before the wait drawn. Each wait after the
/// n-th failed try in a row lies from `FLOOR` to `BASE` times 2 to the
/// n - 1, held to `CAP`: from 0.1 s to 1 s first, to 2 s, to 4 s, and to
/// 64 s from the seventh on.
#[test]
fn each_wait_lies_within_its_doubled_ceiling() {
    for seed in 0..200_u64 {
        for (i, wait) in waits(seed, 12).into_iter().enumerate() {
            let n = i.saturating_add(1);
            assert!(wait >= FLOOR && wait <= ceiling(n), "seed {seed}, wait {n}: {wait:?} past {:?}", ceiling(n));
        }
    }
    assert_eq!(ceiling(7), CAP);
    let start = Instant::now();
    let job = ReopenJob::new(start, 1);
    assert!(job.due(start, true), "at once");
    assert!(!job.due(start, true), "not again before its wait");
    assert!(!job.due(start.checked_add(FLOOR).unwrap().checked_sub(Duration::from_millis(1)).unwrap(), true), "nor before the floor");
}

/// Verifies: [DESIGN] RULES.md D3825. The waits are spread over their
/// ranges, full jitter, not one value: of many jobs, the waits after the
/// seventh failed try fall in each eighth of the range up to `CAP`, and
/// their mean is near half of it. One seed draws the same waits, and
/// jobs of other seeds draw others.
#[test]
fn waits_are_spread_over_their_range() {
    let late: Vec<u64> = (0..2_000_u64).map(|seed| millis(waits(seed, 7)[6])).collect();
    let cap = millis(CAP);
    for eighth in 0..8_u64 {
        let part = |k: u64| cap.saturating_mul(k).checked_div(8).unwrap();
        let (low, high) = (part(eighth), part(eighth.saturating_add(1)));
        assert!(late.iter().any(|w| (low..=high).contains(w)), "none from {low} to {high} ms");
    }
    let mean = late.iter().sum::<u64>().checked_div(u64::try_from(late.len()).unwrap()).unwrap();
    let fifths = |k: u64| cap.saturating_mul(k).checked_div(5).unwrap();
    assert!((fifths(2)..=fifths(3)).contains(&mean), "mean {mean} ms");
    assert_eq!(waits(42, 10), waits(42, 10), "one seed, one sequence");
    assert_ne!(waits(42, 10), waits(43, 10), "another seed, other waits");
}

/// Verifies: [DESIGN] RULES.md D3825. A database not owed opening again is
/// never tried. Once it has run `CAP` since a try was last due the ceiling
/// begins again from `BASE`, and not before.
#[test]
fn the_ceiling_begins_again_after_a_calm() {
    let start = Instant::now();
    let job = ReopenJob::new(start, 7);
    assert!(!job.due(start, false), "not owed, not tried");
    let mut now = start;
    for _ in 0..4_u32 {
        assert!(job.due(now, true));
        now = job.tries.lock().unwrap().at;
    }
    assert_eq!(job.tries.lock().unwrap().ceiling, BASE.saturating_mul(16), "four failed tries");
    assert!(!job.due(now, false));
    assert_eq!(job.tries.lock().unwrap().ceiling, BASE.saturating_mul(16), "no calm yet");
    let calm = now.checked_add(CAP).unwrap().checked_add(LOOK).unwrap();
    assert!(!job.due(calm, false));
    assert_eq!(job.tries.lock().unwrap().ceiling, BASE, "begun again");
    assert!(job.due(calm, true), "a stop after the calm is tried at once");
    assert!(job.tries.lock().unwrap().at <= calm.checked_add(BASE).unwrap(), "its first wait at most one second");
}

/// Verifies: [DESIGN] RULES.md D3825. The job looks again at the next try's
/// time when it comes within a look, so a wait drawn is kept, and a look
/// later otherwise.
#[test]
fn the_job_looks_again_when_its_try_is_due() {
    let start = Instant::now();
    let job = ReopenJob::new(start, 3);
    assert!(job.due(start, true));
    let at = job.tries.lock().unwrap().at;
    assert_eq!(job.next_look(start), at.saturating_duration_since(start).clamp(Duration::from_millis(1), LOOK));
    assert_eq!(job.next_look(at.checked_add(LOOK).unwrap()), Duration::from_millis(1), "due, at once");
    job.tries.lock().unwrap().at = start.checked_add(CAP).unwrap();
    assert_eq!(job.next_look(start), LOOK, "a look at most");
}
