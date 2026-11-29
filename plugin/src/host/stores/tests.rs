//! Unit tests of the spill host kind's inserts (RULES.md R-TEST-1).

use super::*;

/// Verifies: [EXTENSION] RULES.md D250. A SPILL_INSERT's parts are its keys
/// and values in turn, and one whose last key has no value is refused.
/// This is a regression test. Such a key was once dropped in silence.
#[test]
fn a_key_without_its_value_is_refused() {
    let given = vec![b"k1".to_vec(), b"v1".to_vec(), b"k2".to_vec(), b"v2".to_vec()];
    assert_eq!(pairs_of(given).unwrap(), [(b"k1".to_vec(), b"v1".to_vec()), (b"k2".to_vec(), b"v2".to_vec())]);
    assert_eq!(pairs_of(Vec::new()).unwrap(), Vec::<(Vec<u8>, Vec<u8>)>::new());
    let odd = pairs_of(vec![b"k1".to_vec(), b"v1".to_vec(), b"k2".to_vec()]).unwrap_err();
    assert_eq!(odd.state, "38000");
}
