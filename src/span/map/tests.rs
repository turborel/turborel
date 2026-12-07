use super::*;

fn interval(low: &[u8], high: Option<&[u8]>) -> Interval {
    Interval { low: low.to_vec(), high: high.map(<[u8]>::to_vec) }
}

fn piece(range: Option<u64>, low: &[u8], high: Option<&[u8]>) -> Piece {
    Piece { range, keys: interval(low, high) }
}

/// Verifies: [EXTENSION] RULES.md D3772. A key goes to the range learned
/// to hold it, none if none is; learning a range's bounds forgets what it
/// held before and what others were thought to hold of those keys, so a
/// split learned from either side leaves one range for each key.
#[test]
fn a_key_goes_to_the_range_last_learned_to_hold_it() {
    let mut map = RangeMap::default();
    assert_eq!(map.range_of(b"k"), None);
    map.hold(1, Interval::every());
    assert_eq!(map.range_of(b"k"), Some(1));
    map.hold(2, interval(b"m", None));
    assert_eq!((map.range_of(b"k"), map.range_of(b"m"), map.range_of(b"z")), (None, Some(2), Some(2)));
    map.hold(1, interval(b"", Some(b"m")));
    assert_eq!((map.range_of(b"k"), map.range_of(b"m")), (Some(1), Some(2)));
    assert_eq!(map.bounds_of(1), Some(interval(b"", Some(b"m"))));
    map.forget(2);
    assert_eq!((map.range_of(b"z"), map.bounds_of(2)), (None, None));
    map.hold(3, interval(b"a", Some(b"a")));
    assert_eq!(map.bounds_of(3), None);
}

/// Verifies: [EXTENSION] RULES.md D3772, D3617. A range merged away is
/// forwarded to the range that took its keys, along a chain of forwards,
/// and holds no key; a chain that comes round, or is longer than
/// FORWARDS, says the map is wrong; learning the range's bounds again
/// takes its forward away.
#[test]
fn a_range_merged_away_is_forwarded_along_its_chain() {
    let mut map = RangeMap::default();
    map.hold(2, interval(b"m", None));
    map.forward(2, 1);
    map.forward(1, 5);
    assert_eq!((map.forwarded(2), map.forwarded(5), map.range_of(b"z")), (Some(5), Some(5), None));
    map.forward(5, 2);
    assert_eq!(map.forwarded(2), None);
    map.hold(5, Interval::every());
    assert_eq!(map.forwarded(2), Some(5));
    let mut long = RangeMap::default();
    for r in 0..=u64::try_from(FORWARDS).unwrap() {
        long.forward(r, r.saturating_add(1));
    }
    assert_eq!(long.forwarded(0), None);
    assert_eq!(long.forwarded(1), Some(u64::try_from(FORWARDS).unwrap().saturating_add(1)));
}

/// Verifies: [EXTENSION] RULES.md D3772. A read's keys are cut into
/// pieces in key order, each the part one range is known to hold, the
/// gaps no range is known to hold pieces of none, an empty read none, and
/// a read within one range one piece.
#[test]
fn a_read_is_cut_into_the_pieces_each_range_holds() {
    let mut map = RangeMap::default();
    map.hold(1, interval(b"", Some(b"f")));
    map.hold(2, interval(b"f", Some(b"m")));
    map.hold(3, interval(b"t", None));
    assert_eq!(
        map.pieces(&Interval::every()),
        vec![piece(Some(1), b"", Some(b"f")), piece(Some(2), b"f", Some(b"m")), piece(None, b"m", Some(b"t")), piece(Some(3), b"t", None)]
    );
    assert_eq!(map.pieces(&interval(b"g", Some(b"h"))), vec![piece(Some(2), b"g", Some(b"h"))]);
    assert_eq!(
        map.pieces(&interval(b"c", Some(b"p"))),
        vec![piece(Some(1), b"c", Some(b"f")), piece(Some(2), b"f", Some(b"m")), piece(None, b"m", Some(b"p"))]
    );
    assert_eq!(map.pieces(&interval(b"x", Some(b"x"))), Vec::new());
    assert_eq!(RangeMap::default().pieces(&interval(b"a", None)), vec![piece(None, b"a", None)]);
}

/// Verifies: [EXTENSION] RULES.md D3772. The range known nearest a key
/// not known to be held is the one whose keys end at or below it, not one
/// past it, and the one whose keys begin at or past the end of a read,
/// with a gap of unknown keys between either way; none where none is
/// known that way.
#[test]
fn the_ranges_known_nearest_a_key_are_found_across_a_gap() {
    let mut map = RangeMap::default();
    map.hold(1, interval(b"", Some(b"c")));
    map.hold(2, interval(b"c", Some(b"f")));
    map.hold(4, interval(b"p", Some(b"t")));
    assert_eq!((map.below(b"k"), map.above(b"m")), (Some(2), Some(4)));
    assert_eq!((map.below(b"f"), map.above(b"p")), (Some(2), Some(4)));
    assert_eq!((map.below(b"d"), map.below(b"b")), (Some(1), None));
    assert_eq!((map.above(b"u"), map.range_of(b"k"), map.range_of(b"e")), (None, None, Some(2)));
}
