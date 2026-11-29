//! Unit tests of MurmurHash3's finalizer (RULES.md R-TEST-1, R-TEST-2).

use std::collections::HashSet;

use super::*;

/// Verifies: [DESIGN] RULES.md D30, `fmix64`. The finalizer of 0 is 0.
/// Distinct inputs in sequence give distinct outputs, which differ from
/// their inputs.
#[test]
fn the_finalizer_is_one_to_one() {
    assert_eq!(fmix64(0), 0, "the finalizer of 0 is 0");
    let mixed: HashSet<u64> = (1..10_000_u64).map(fmix64).collect();
    assert_eq!(mixed.len(), 9_999);
    assert!((1..10_000_u64).all(|n| fmix64(n) != n));
}
