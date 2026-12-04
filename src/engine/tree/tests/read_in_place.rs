//! Unit tests of a value read where it lies in its leaf, with nothing
//! copied out (RULES.md D2906, `write.rs`).

use super::*;

/// Verifies: [DESIGN] RULES.md D2906. `get_with` hands its reader the
/// value `get` gives, of a key in a tree of many leaves, none for a key
/// absent, and the reader's error.
#[test]
fn a_value_is_read_where_it_lies_as_get_gives_it() {
    let (tree, _s) = tree("read-in-place");
    for n in 0..2_000_u64 {
        let mut value = VALUE.to_vec();
        value.extend_from_slice(&n.to_be_bytes());
        assert!(tree.insert(&key(n.saturating_mul(2)), &value).unwrap());
    }
    for n in [0_u64, 777, 1_999] {
        let got = tree.get_with(&key(n.saturating_mul(2)), |value| Ok(value.to_vec())).unwrap();
        assert_eq!(got, tree.get(&key(n.saturating_mul(2))).unwrap(), "as get gives it");
        assert_eq!(got.as_deref().and_then(|v| v.get(VALUE.len()..)), Some(&n.to_be_bytes()[..]));
    }
    assert_eq!(tree.get_with(&key(3), |_| Ok(())).unwrap(), None, "an absent key");
    let refused = tree.get_with(&key(2), |_| Err::<(), _>(SqlError::new(Code::Corrupt, "no"))).unwrap_err();
    assert_eq!(refused.code, Code::Corrupt, "the reader's error");
}
