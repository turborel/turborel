//! Unit tests of the groups each morsel of a split finds (RULES.md D3851).

use std::cell::Cell;

use super::at::touching;
use super::within;
use crate::storage::RowId;

/// `count` spans of ids in row id order and disjoint, of widths 1 to 5,
/// with gaps of 0 to 2 ids between them.
fn spans(count: u64) -> Vec<(RowId, RowId)> {
    let mut at = 0;
    (0..count)
        .map(|n| {
            let first = at + n % 3;
            let last = first + n % 5;
            at = last + 1;
            (first, last)
        })
        .collect()
}

/// The ranges of morsels over `spans`, cut at each id from 0 past their
/// last by `step`, the last open at its end.
fn ranges(spans: &[(RowId, RowId)], step: u64) -> Vec<(RowId, Option<RowId>)> {
    let end = spans.last().map_or(0, |s| s.1 + 2);
    let cuts: Vec<RowId> = (1..).map(|n| n * step).take_while(|&c| c <= end).collect();
    let firsts = std::iter::once(0).chain(cuts.iter().copied());
    let ends = cuts.iter().copied().map(Some).chain(std::iter::once(None));
    firsts.zip(ends).collect()
}

#[test]
fn each_morsel_finds_the_groups_a_filter_of_them_all_finds() {
    let spans = spans(200);
    for step in [1, 2, 3, 7, 40, 1000] {
        for range in ranges(&spans, step) {
            let (first, end) = range;
            let below = |id: RowId| end.is_none_or(|end| id < end);
            let inside: Vec<usize> = (0..spans.len()).filter(|&n| spans[n].0 >= first && below(spans[n].1)).collect();
            let touched: Vec<usize> = (0..spans.len()).filter(|&n| spans[n].1 >= first && below(spans[n].0)).collect();
            assert_eq!(within(&spans, |s| *s, range).collect::<Vec<_>>(), inside, "within {range:?}");
            assert_eq!(touching(&spans, |s| *s, range).collect::<Vec<_>>(), touched, "touching {range:?}");
        }
    }
}

#[test]
fn the_steps_a_morsel_takes_to_find_its_groups_grow_with_their_log() {
    let read = Cell::new(0_u64);
    let ids = |s: &(RowId, RowId)| {
        read.set(read.get() + 1);
        *s
    };
    let mut steps = Vec::new();
    for count in [1_u64 << 8, 1 << 11, 1 << 14] {
        let spans = spans(count);
        let ranges = ranges(&spans, 64);
        read.set(0);
        let found: usize = ranges.iter().map(|&range| within(&spans, ids, range).len() + touching(&spans, ids, range).len()).sum();
        assert!(found >= spans.len());
        let morsels = u64::try_from(ranges.len()).unwrap();
        steps.push((count, read.get() / morsels));
    }
    // Two binary searches each of within and touching, of at most
    // log2(count) + 1 reads each.
    for &(count, per) in &steps {
        assert!(per <= 4 * (u64::from(count.ilog2()) + 1), "{per} reads a morsel of {count} groups");
    }
    let (small, large) = (steps[0].1, steps[2].1);
    assert!(large <= small + 4 * 6 + 4, "{steps:?}");
}
