//! Unit tests of the units of a grouping's last wave (RULES.md D1326).

use super::{Unit, units};

/// The sub-parts of each partition among `units`, in their order.
fn subs(units: &[Unit]) -> Vec<(usize, usize)> {
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for unit in units {
        match counts.last_mut().filter(|(part, _)| *part == unit.part) {
            Some((_, count)) => *count = count.saturating_add(1),
            None => counts.push((unit.part, 1)),
        }
    }
    counts
}

/// Verifies: [DESIGN] RULES.md D1326 a partition that holds more than a
/// thread's share of all the groups is split into the fewest sub-parts,
/// a power of two no more than the threads' next, each of no more than a
/// share were its groups spread evenly, and named in their order; one
/// of a share or less, one that may not be split, and every partition
/// on one thread are one unit each.
///
/// Decision: split of a partition past a share that may be split. Past
/// a share and splittable: split. At a share exactly: one unit (the
/// count alone differs). Not splittable: one unit (that alone differs).
#[test]
fn a_partition_past_a_threads_share_is_split_into_sub_parts() {
    // 1,000 groups on 8 threads: a share is 125.
    let held = [(125, true), (126, true), (300, true), (400, false), (49, true), (0, true)];
    let made = units(&held, 8);
    assert_eq!(subs(&made), [(0, 1), (1, 2), (2, 4), (3, 1), (4, 1), (5, 1)]);
    assert_eq!(made[1..3], [Unit { part: 1, sub: 0, bits: 1 }, Unit { part: 1, sub: 1, bits: 1 }]);
    assert!(made.iter().filter(|unit| unit.part == 2).map(|unit| unit.sub).eq(0..4), "named in order");
    assert!(made.iter().all(|unit| unit.part == 2 || unit.part == 1 || unit.bits == 0));
    // One partition of nearly all on 6 threads: 8 sub-parts, the power
    // of two next to 6.
    assert_eq!(subs(&units(&[(990, true), (10, true)], 6)), [(0, 8), (1, 1)]);
    assert_eq!(subs(&units(&[(990, true), (10, true)], 1)), [(0, 1), (1, 1)], "one thread splits nothing");
    assert_eq!(subs(&units(&[(0, true), (0, true)], 8)), [(0, 1), (1, 1)], "no group");
}
