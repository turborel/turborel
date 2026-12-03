//! \[DESIGN\] (RULES.md D1508, D1574, D1576) A range of keys of a method's
//! B-link tree cut into parts at keys of the tree's, for the methods that
//! keep their entries in one, whose keys are made of an entry's values and
//! row alone. Every member makes the same bytes of the same entry, so the
//! cuts mean the same entries on every member, whatever shape its tree
//! has. A part is the keys above one cut up to the next, including it, as
//! a key equal to a cut is of the child left of it (`engine/tree/node.rs`).

use std::ops::Bound;

use crate::engine::tree::BLinkTree;
use crate::index::Probe;

/// A range of a tree's keys, its lower bound and its upper.
pub(crate) type KeyRange = (Bound<Vec<u8>>, Bound<Vec<u8>>);

/// \[DESIGN\] (RULES.md D1570, D1576) Whether a label or reachability
/// index cuts a probe of `probe`'s kind, a read of every entry, the one
/// probe either answers. It is of the kind alone, as EXPLAIN shows the cut
/// before the read (`index::scan_cut_order`).
pub(crate) fn every_entry(probe: &Probe) -> bool {
    match probe {
        Probe::All => true,
        Probe::Columns(_)
        | Probe::Compare { .. }
        | Probe::Prefix { .. }
        | Probe::Range { .. }
        | Probe::Predicate { .. }
        | Probe::Xml(_) => false,
    }
}

/// Up to about `most` keys of `tree`'s inner nodes within `range`, which
/// cut it into parts of about as many entries each, in order. None if the
/// tree cannot be read.
pub(crate) fn cuts(tree: &BLinkTree, range: &KeyRange, most: usize) -> Option<Vec<Vec<u8>>> {
    tree.cuts(range.0.as_ref().map(Vec::as_slice), range.1.as_ref().map(Vec::as_slice), most).ok()
}

/// `range` cut at `cuts` into `cuts.len() + 1` parts, in order, each
/// within `range`, so cuts outside it give empty parts. None if the cuts
/// do not ascend, as no tree gives them so.
pub(crate) fn parts(range: KeyRange, cuts: &[Vec<u8>]) -> Option<Vec<KeyRange>> {
    if cuts.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let (first, last) = range;
    let mut lower = first.clone();
    let mut out = Vec::with_capacity(cuts.len().saturating_add(1));
    for cut in cuts {
        let upper = lower_of(Bound::Included(cut.clone()), &last);
        let next = higher_of(Bound::Excluded(cut.clone()), &first);
        out.push((std::mem::replace(&mut lower, next), upper));
    }
    out.push((lower, last));
    Some(out)
}

/// The higher of two lower bounds.
fn higher_of(a: Bound<Vec<u8>>, b: &Bound<Vec<u8>>) -> Bound<Vec<u8>> {
    let (Some(x), Some(y)) = (key_of(&a), key_of(b)) else { return if key_of(&a).is_some() { a } else { b.clone() } };
    if y > x || (y == x && excludes(b)) { b.clone() } else { a }
}

/// The lower of two upper bounds.
fn lower_of(a: Bound<Vec<u8>>, b: &Bound<Vec<u8>>) -> Bound<Vec<u8>> {
    let (Some(x), Some(y)) = (key_of(&a), key_of(b)) else { return if key_of(&a).is_some() { a } else { b.clone() } };
    if y < x || (y == x && excludes(b)) { b.clone() } else { a }
}

/// The key a bound is at, none if it is unbounded.
fn key_of(bound: &Bound<Vec<u8>>) -> Option<&[u8]> {
    match bound {
        Bound::Included(k) | Bound::Excluded(k) => Some(k),
        Bound::Unbounded => None,
    }
}

/// Whether a bound excludes its key.
fn excludes(bound: &Bound<Vec<u8>>) -> bool {
    matches!(bound, Bound::Excluded(_))
}

/// Whether `key` lies within `range`.
#[cfg(test)]
fn within(key: &[u8], range: &KeyRange) -> bool {
    let above = match &range.0 {
        Bound::Included(l) => key >= l.as_slice(),
        Bound::Excluded(l) => key > l.as_slice(),
        Bound::Unbounded => true,
    };
    let below = match &range.1 {
        Bound::Included(u) => key <= u.as_slice(),
        Bound::Excluded(u) => key < u.as_slice(),
        Bound::Unbounded => true,
    };
    above && below
}

// Unit tests of ranges cut and bounds met, each condition of a bound's
// choice shown to decide it (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;

    fn k(b: &[u8]) -> Vec<u8> {
        b.to_vec()
    }

    /// Verifies: [DESIGN] RULES.md D1508, D1576. A range is cut into a part
    /// below each cut, including it, and one past the last, each within the
    /// range, and keys fall in exactly one part.
    #[test]
    fn a_range_is_cut_into_parts_each_key_in_one() {
        let range = (Bound::Included(k(b"b")), Bound::Excluded(k(b"y")));
        let parts = parts(range.clone(), &[k(b"d"), k(b"m")]).unwrap();
        assert_eq!(parts.len(), 3);
        for key in [&b"b"[..], b"c", b"d", b"e", b"m", b"n", b"x"] {
            assert_eq!(parts.iter().filter(|p| within(key, p)).count(), 1, "{key:?}");
        }
        for key in [&b"a"[..], b"y", b"z"] {
            assert!(parts.iter().all(|p| !within(key, p)), "{key:?}");
        }
        assert!(within(b"d", &parts[0]) && within(b"m", &parts[1]), "a key equal to a cut is of the part below it");
    }

    /// Verifies: [DESIGN] RULES.md D1508. Cuts that do not ascend are
    /// refused, no cut gives one part, the whole range, and cuts outside
    /// the range give empty parts that hold no key of it.
    #[test]
    fn cuts_not_ascending_are_refused_and_outside_ones_give_empty_parts() {
        let all = (Bound::Unbounded, Bound::Unbounded);
        assert!(parts(all.clone(), &[k(b"m"), k(b"d")]).is_none());
        assert!(parts(all.clone(), &[k(b"m"), k(b"m")]).is_none());
        assert_eq!(parts(all, &[]).unwrap().len(), 1);
        let range = (Bound::Included(k(b"m")), Bound::Included(k(b"p")));
        let cut = parts(range, &[k(b"a"), k(b"z")]).unwrap();
        assert!(!within(b"a", &cut[0]) && !within(b"b", &cut[0]), "below the range");
        assert!(within(b"m", &cut[1]) && within(b"p", &cut[1]));
        assert!(!within(b"z", &cut[2]), "past the range");
    }

    /// Verifies: [DESIGN] RULES.md R-TEST-8, D1576. MC/DC of the higher of
    /// two lower bounds, `y > x || (y == x && b excludes)`. The first
    /// condition alone takes b (y > x); y == x with b excluding takes b,
    /// with b including takes a (the tie's second condition); y < x takes a.
    #[test]
    fn the_higher_lower_bound_is_chosen_by_each_condition() {
        assert_eq!(higher_of(Bound::Included(k(b"a")), &Bound::Included(k(b"b"))), Bound::Included(k(b"b")));
        assert_eq!(higher_of(Bound::Included(k(b"b")), &Bound::Excluded(k(b"b"))), Bound::Excluded(k(b"b")));
        assert_eq!(higher_of(Bound::Excluded(k(b"b")), &Bound::Included(k(b"b"))), Bound::Excluded(k(b"b")));
        assert_eq!(higher_of(Bound::Included(k(b"c")), &Bound::Included(k(b"b"))), Bound::Included(k(b"c")));
        assert_eq!(higher_of(Bound::Unbounded, &Bound::Included(k(b"b"))), Bound::Included(k(b"b")));
        assert_eq!(higher_of(Bound::Included(k(b"b")), &Bound::Unbounded), Bound::Included(k(b"b")));
        assert_eq!(lower_of(Bound::Included(k(b"c")), &Bound::Included(k(b"b"))), Bound::Included(k(b"b")));
        assert_eq!(lower_of(Bound::Included(k(b"b")), &Bound::Excluded(k(b"b"))), Bound::Excluded(k(b"b")));
        assert_eq!(lower_of(Bound::Excluded(k(b"b")), &Bound::Included(k(b"b"))), Bound::Excluded(k(b"b")));
        assert_eq!(lower_of(Bound::Included(k(b"a")), &Bound::Included(k(b"b"))), Bound::Included(k(b"a")));
        assert_eq!(lower_of(Bound::Unbounded, &Bound::Excluded(k(b"b"))), Bound::Excluded(k(b"b")));
    }
}
