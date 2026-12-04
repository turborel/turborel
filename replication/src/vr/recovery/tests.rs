//! Unit tests of a member taken out of its group, its journal's state
//! made a group of it alone (RULES.md D2914, D2915, D2916, R-TEST-1).

use super::*;
use crate::Consensus;
use crate::vr::VrOptions;

/// Member 1 of a group of three.
fn me() -> Member {
    Member { id: ReplicaId(1), address: "a:1".into() }
}

/// A journal of member 1 of a group of three in epoch 2, its records 5 to
/// 10 held, its state of view 7 and commit-number 9.
fn journal() -> Recovered {
    let configuration = vec![me(), Member { id: ReplicaId(2), address: "b:2".into() }, Member { id: ReplicaId(3), address: "c:3".into() }];
    let state = ViewState { epoch: 2, began: 5, configuration, highest: 3, view: 7, normal_view: 7, commit: 9, removed: false };
    Recovered { state: Some(state.encode()), first: Lsn(4), records: vec![vec![1_u8].into(); 6], ..Recovered::default() }
}

/// Verifies: [DESIGN] RULES.md D2914, D2916. Taken out, the state enters the
/// next epoch, of member 1 alone, beginning at the last record held, which
/// is committed, in view 0, the highest number the group gave kept. The
/// replica made from it is in a view change, by which it serves alone.
#[test]
fn a_member_taken_out_enters_the_next_epoch_alone() {
    let mut held = journal();
    assert_eq!(Vr::taken_out(&mut held, &me()).unwrap(), Some(3));
    let state = ViewState::decode(held.state.as_deref().unwrap()).unwrap();
    let expected =
        ViewState { epoch: 3, began: 10, configuration: vec![me()], highest: 3, view: 0, normal_view: 0, commit: 10, removed: false };
    assert_eq!(state.encode(), expected.encode());
    let vr = Vr::restart(&[me()], ReplicaId(1), VrOptions::default(), held, 1).unwrap();
    assert!(vr.changing_view(), "its view changed alone as it opens");
}

/// Verifies: [DESIGN] RULES.md D2915. Asked again of a state that names the
/// member alone, nothing changes, so one epoch is entered. A journal of no
/// state, of a member that never joined, is refused (SQLCODE -910).
#[test]
fn a_member_alone_already_is_kept_and_one_of_no_state_refused() {
    let mut held = journal();
    Vr::taken_out(&mut held, &me()).unwrap();
    let once = held.state.clone();
    assert_eq!(Vr::taken_out(&mut held, &me()).unwrap(), None);
    assert_eq!(held.state, once);
    let mut empty = Recovered::default();
    assert_eq!(Vr::taken_out(&mut empty, &me()).unwrap_err().sqlcode(), -910_i32);
}
