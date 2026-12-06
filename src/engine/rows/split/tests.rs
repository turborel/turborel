//! Unit tests of the groups each morsel of a split finds (RULES.md D3851).

use std::cell::Cell;

use super::at::touching;
use super::within;
use crate::storage::RowId;

/// `count` spans of ids in row id order and disjoint, of widths 1 to 5,
/// with gaps of 0 to 2 ids between them.
fn spans(count: u64) -> Vec<(RowId, RowId)> {
    let mut at = 0_u64;
    (0..count)
        .map(|n| {
            let first = at.saturating_add(n.wrapping_rem(3));
            let last = first.saturating_add(n.wrapping_rem(5));
            at = last.saturating_add(1);
            (first, last)
        })
        .collect()
}

/// The ranges of morsels over `spans`, cut at each id from 0 past their
/// last by `step`, the last open at its end.
fn ranges(spans: &[(RowId, RowId)], step: u64) -> Vec<(RowId, Option<RowId>)> {
    let end = spans.last().map_or(0, |s| s.1.saturating_add(2));
    let cuts: Vec<RowId> = (step..=end).step_by(usize::try_from(step).unwrap()).collect();
    let firsts = std::iter::once(0).chain(cuts.iter().copied());
    let ends = cuts.iter().copied().map(Some).chain(std::iter::once(None));
    firsts.zip(ends).collect()
}

/// Verifies: [DESIGN] (RULES.md D3851) the groups each morsel finds by
/// binary search, those wholly within its ids and those its ids touch, are
/// those a filter of every group finds, over spans of several widths and
/// gaps cut at several steps.
#[test]
fn each_morsel_finds_the_groups_a_filter_of_them_all_finds() {
    let spans = spans(200_u64);
    for step in [1_u64, 2, 3, 7, 40, 1000] {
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

/// Verifies: [DESIGN] (RULES.md D3851) the ids a morsel reads to find its
/// groups stay within four binary searches as the groups grow, so finding
/// them costs the log of the groups, not all of them.
#[test]
fn the_steps_a_morsel_takes_to_find_its_groups_grow_with_their_log() {
    let read = Cell::new(0_u64);
    let ids = |s: &(RowId, RowId)| {
        read.set(read.get().saturating_add(1));
        *s
    };
    let mut steps = Vec::new();
    for count in [1_u64 << 8_u32, 1_u64 << 11_u32, 1_u64 << 14_u32] {
        let spans = spans(count);
        let ranges = ranges(&spans, 64);
        read.set(0);
        let found: usize =
            ranges.iter().map(|&range| within(&spans, ids, range).len().saturating_add(touching(&spans, ids, range).len())).sum();
        assert!(found >= spans.len());
        let morsels = u64::try_from(ranges.len()).unwrap();
        steps.push((count, read.get().checked_div(morsels).unwrap()));
    }
    // Two binary searches each of within and touching, of at most
    // log2(count) + 1 reads each.
    for &(count, per) in &steps {
        let most = u64::from(count.ilog2()).saturating_add(1).saturating_mul(4);
        assert!(per <= most, "{per} reads a morsel of {count} groups");
    }
    let (small, large) = (steps[0].1, steps[2].1);
    assert!(large <= small.saturating_add(4 * 6 + 4), "{steps:?}");
}
