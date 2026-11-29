//! Tests of the states of a search.

use super::*;

/// Verifies: [DESIGN] a state held in a dense array is counted with the
/// bytes the array grew by to hold it, once, so the arrays are charged to
/// the search's work area. Regression test: a state at a high row grew
/// its array by four bytes a row and was counted as its own bytes alone.
#[test]
fn dense_arrays_are_counted_as_they_grow() {
    let mut states = States { dense: Some(Dense::default()), ..States::default() };
    let row = 1_000_000_u64;
    let (far, far_new) = states.node(ElementId::new(0, row), Vec::new());
    assert!(far_new);
    let grown = usize::try_from(row).unwrap().checked_mul(size_of::<u32>()).unwrap();
    let counted = states.bytes(far);
    assert!(counted >= STATE_BYTES.checked_add(grown).unwrap(), "{counted}");
    let (near, near_new) = states.node(ElementId::new(0, 1), Vec::new());
    assert!(near_new);
    assert_eq!(states.bytes(near), STATE_BYTES);
}
