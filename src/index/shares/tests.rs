//! Unit tests of a graph read's shares of one whole walk, cut by the
//! hashes of row ids (RULES.md D1584).

use super::*;

const STAMP: Stamp = (7, 0xABCD);

/// Verifies: [DESIGN] RULES.md D1584, D1570. The cuts of a walk into four
/// shares ascend as their bytes do, read back as four shares of their
/// stamp, and every row falls in exactly one share, each share holding
/// some of a thousand rows.
#[test]
fn shares_hold_each_row_once_in_cuts_that_ascend() {
    let cuts = share_cuts(4, STAMP).unwrap();
    assert_eq!(cuts.len(), 3);
    assert!(cuts.windows(2).all(|pair| pair[0] < pair[1]), "the cuts ascend as bytes");
    let shares = Shares::of(&cuts).unwrap();
    assert_eq!((shares.count(), shares.stamp()), (4, STAMP));
    let mut sizes = [0_usize; 4];
    for row in 0..1_000_u64 {
        let held: Vec<usize> = (0..4).filter(|n| shares.holds(*n, row)).collect();
        assert_eq!(held.len(), 1, "row {row} in one share");
        sizes[held[0]] += 1;
    }
    assert!(sizes.iter().all(|s| *s > 150), "the hashes are cut evenly: {sizes:?}");
}

/// Verifies: [DESIGN] RULES.md D1584. A walk is not cut into fewer than
/// two shares, and two shares cut the hashes at their middle.
#[test]
fn a_walk_is_cut_into_two_shares_at_least() {
    assert_eq!(share_cuts(0, STAMP), None);
    assert_eq!(share_cuts(1, STAMP), None);
    let cuts = share_cuts(2, STAMP).unwrap();
    assert_eq!(cuts, vec![[(u64::MAX >> 1_u32).to_be_bytes(), 7_u64.to_be_bytes(), 0xABCD_u64.to_be_bytes()].concat()]);
}

/// Verifies: [DESIGN] RULES.md D1584 (MC/DC). Cuts read as shares only if
/// there is one, each is three words, they ascend and they share a stamp.
/// Each condition alone, false with the others true, refuses them.
#[test]
fn cuts_read_as_shares_only_whole_ascending_and_of_one_stamp() {
    let cut = |end: u64, (seq, print): Stamp| [end.to_be_bytes(), seq.to_be_bytes(), print.to_be_bytes()].concat();
    assert!(Shares::of(&[cut(5, STAMP), cut(9, STAMP)]).is_some(), "every condition holds");
    assert_eq!(Shares::of(&[]), None, "no cut, so no stamp");
    assert_eq!(Shares::of(&[cut(5, STAMP), cut(9, STAMP)[..16].to_vec()]), None, "a cut of two words");
    assert_eq!(Shares::of(&[cut(5, STAMP), [cut(9, STAMP), vec![0]].concat()]), None, "a cut with a byte over");
    assert_eq!(Shares::of(&[cut(9, STAMP), cut(5, STAMP)]), None, "cuts that descend");
    assert_eq!(Shares::of(&[cut(5, STAMP), cut(5, STAMP)]), None, "cuts that repeat");
    assert_eq!(Shares::of(&[cut(5, STAMP), cut(9, (8, 0xABCD))]), None, "another sequence");
    assert_eq!(Shares::of(&[cut(5, STAMP), cut(9, (7, 0xABCE))]), None, "another fingerprint");
}

/// Verifies: [DESIGN] RULES.md D1584 (MC/DC). A copy walks parts another
/// cut only if its sequence is the cut's and then its fingerprint is.
/// The pairs are these. Sequence equal and fingerprint equal walks, and
/// against it a sequence differing declines without the fingerprint asked,
/// and a fingerprint differing under an equal sequence declines. A copy of
/// no sequence or no fingerprint declines too.
#[test]
fn a_copy_walks_parts_only_of_its_own_sequence_and_fingerprint() {
    let print = |value: Option<u64>| move || value;
    assert!(walks_alike(Some(7), &mut print(Some(0xABCD)), STAMP), "both equal");
    let mut never = || -> Option<u64> { panic!("a sequence that differs asks no fingerprint") };
    assert!(!walks_alike(Some(8), &mut never, STAMP), "the sequence differs");
    assert!(!walks_alike(None, &mut never, STAMP), "no sequence");
    assert!(!walks_alike(Some(7), &mut print(Some(0xABCE)), STAMP), "an equal sequence and another fingerprint");
    assert!(!walks_alike(Some(7), &mut print(None), STAMP), "no fingerprint");
}
