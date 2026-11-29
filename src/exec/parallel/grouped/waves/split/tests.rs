//! Unit tests of the units of a grouping's last wave (RULES.md D1326,
//! D1435).

use super::{Unit, taken_order, units};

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
/// a power of two, each of no more than a share were its groups spread
/// evenly, and named in their order; one of a share or less, one that
/// may not be split, and every partition on one thread are one unit
/// each, a share one part.
///
/// Decision: split of a partition past a share that may be split. Past
/// a share and splittable: split. At a share exactly: one unit (the
/// count alone differs). Not splittable: one unit (that alone differs).
#[test]
fn a_partition_past_a_threads_share_is_split_into_sub_parts() {
    // 1,000 groups on 8 threads: a share is 125.
    let held = [(125, true), (126, true), (300, true), (400, false), (49, true), (0, true)];
    let made = units(&held, (8, 1));
    assert_eq!(subs(&made), [(0, 1), (1, 2), (2, 4), (3, 1), (4, 1), (5, 1)]);
    assert_eq!(made[1..3], [Unit { part: 1, sub: 0, bits: 1 }, Unit { part: 1, sub: 1, bits: 1 }]);
    assert!(made.iter().filter(|unit| unit.part == 2).map(|unit| unit.sub).eq(0..4), "named in order");
    assert!(made.iter().all(|unit| unit.part == 2 || unit.part == 1 || unit.bits == 0));
    // One partition of nearly all on 6 threads: 8 sub-parts, the power
    // of two next to 6.
    assert_eq!(subs(&units(&[(990, true), (10, true)], (6, 1))), [(0, 8), (1, 1)]);
    assert_eq!(subs(&units(&[(990, true), (10, true)], (1, 1))), [(0, 1), (1, 1)], "one thread splits nothing");
    assert_eq!(subs(&units(&[(0, true), (0, true)], (8, 1))), [(0, 1), (1, 1)], "no group");
}

/// Verifies: [DESIGN] RULES.md D1435 of a share of several parts, a
/// partition that holds more than a part is split into the fewest
/// sub-parts, a power of two, each of no more than a part, on more than
/// one thread alone.
///
/// Decision: split of a partition past a part, on several threads, that
/// may be split. Past a part on 8 threads and splittable: split. Within
/// a part: one unit (the count alone differs). On one thread:
/// one unit (the threads alone differ). Not splittable: one unit (that
/// alone differs).
#[test]
fn a_partition_past_a_part_of_a_share_is_split_on_several_threads() {
    // 1,000 groups on 8 threads, a share of 2 parts: a part is 62.5.
    let held = [(62, true), (63, true), (126, true), (300, false), (449, false)];
    assert_eq!(subs(&units(&held, (8, 2))), [(0, 1), (1, 2), (2, 4), (3, 1), (4, 1)]);
    assert_eq!(subs(&units(&held, (8, 1))), [(0, 1), (1, 1), (2, 2), (3, 1), (4, 1)], "a share of one part");
    assert_eq!(subs(&units(&[(990, true), (10, true)], (1, 2))), [(0, 1), (1, 1)], "one thread splits nothing");
    assert_eq!(subs(&units(&[(990, true), (10, true)], (6, 2))), [(0, 16), (1, 1)], "the power of two next to 12");
}

/// Verifies: [DESIGN] RULES.md D1435 the units of the last wave are
/// taken by the groups each holds, the most first, a split partition's
/// spread evenly over its sub-parts, and units that hold as many in the
/// order of their numbers.
#[test]
fn the_last_waves_units_are_taken_largest_first() {
    // 500 groups on 4 threads: a share is 125, so partition 1 is split
    // into 4 sub-parts of 75 each, behind partitions 0 and 2 of 100.
    let held = [(100, true), (300, true), (100, true), (0, true)];
    let made = units(&held, (4, 1));
    assert_eq!(subs(&made), [(0, 1), (1, 4), (2, 1), (3, 1)]);
    assert_eq!(taken_order(&made, &held), [0, 5, 1, 2, 3, 4, 6]);
    let late = [(1, true), (2, true), (900, true)];
    assert_eq!(taken_order(&units(&late, (1, 1)), &late), [2, 1, 0], "the heaviest partition, last by number, first");
}
