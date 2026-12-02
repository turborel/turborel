//! The role a Hello names, in its tail (RULES.md D2605), and a
//! ChangeUser's (RULES.md D2606).

use super::{FAILED, kind_of, request_round_trip};
use crate::capability::{self, Capabilities};
use crate::*;

/// A Hello as a client of `database` and `role` sends it.
fn hello(database: Option<&str>, role: Option<&str>) -> Request {
    Request::Hello {
        version: VERSION,
        user: "ANN".into(),
        mechanism: "trust".into(),
        initial: Vec::new(),
        capabilities: vec![capability::ROLE.into()],
        attributes: Vec::new(),
        database: database.map(str::to_owned),
        role: role.map(str::to_owned),
    }
}

/// The body of `request`, its header taken off.
fn body_of(request: &Request) -> Vec<u8> {
    let mut bytes = Vec::new();
    request.encode(&mut bytes);
    bytes.split_off(HEADER)
}

/// Verifies: [EXTENSION] RULES.md D2605, D185. A Hello naming a role
/// reads back with it, with a database before it or none; one naming none
/// is byte for byte the Hello before the capability, its tail empty; the
/// role's tag follows the database's; the capability is one of version
/// 1's.
#[test]
fn a_hello_names_its_role_in_its_tail() {
    let named = hello(None, Some("clerk"));
    request_round_trip(&named);
    request_round_trip(&hello(Some("sales"), Some("\"Mixed Case\"")));
    let Request::Hello { role, database, .. } = Request::decode(b'H', &body_of(&named)).unwrap() else { panic!("not a Hello") };
    assert_eq!((role.as_deref(), database), (Some("clerk"), None));
    let none = body_of(&hello(None, None));
    let longer = body_of(&named);
    assert_eq!(longer.len(), none.len() + 1 + 4 + "clerk".len(), "a tag, a length and the name");
    assert_eq!(longer[..none.len()], none[..], "the first form, then the tag");
    assert_eq!(longer[none.len()], 22, "the tag of the role");
    let both = body_of(&hello(Some("s"), Some("r")));
    assert_eq!(both[none.len()], 21, "the database first");
    assert!(Capabilities::all().has(capability::ROLE));
}

/// Verifies: [EXTENSION] RULES.md D2605, D185. A Hello whose role comes
/// before its database, or twice, has its tail out of order, and is a
/// connection failure (SQLSTATE 08006).
#[test]
fn a_role_out_of_place_is_a_connection_failure() {
    let none = body_of(&hello(None, None)).len();
    let both = body_of(&hello(Some("s"), Some("r")));
    let (database, role) = (both[none..none + 6].to_vec(), both[none + 6..].to_vec());
    let mut swapped = both[..none].to_vec();
    swapped.extend_from_slice(&role);
    swapped.extend_from_slice(&database);
    assert_eq!(kind_of(&Request::decode(b'H', &swapped).unwrap_err()), FAILED, "the database after the role");
    let mut twice = both.clone();
    twice.extend_from_slice(&role);
    assert_eq!(kind_of(&Request::decode(b'H', &twice).unwrap_err()), FAILED, "the role twice");
}

/// Verifies: [EXTENSION] RULES.md D2606, D185. A ChangeUser naming a role
/// reads back with it, in a tail of tag 22 after the first bytes; one
/// naming none is byte for byte the ChangeUser before the capability.
#[test]
fn a_change_user_names_its_role_in_its_tail() {
    let changed = |role: Option<&str>| Request::ChangeUser {
        user: "BOB".into(),
        mechanism: "password".into(),
        initial: b"secret".to_vec(),
        role: role.map(str::to_owned),
    };
    request_round_trip(&changed(Some("clerk")));
    request_round_trip(&changed(None));
    let (none, named) = (body_of(&changed(None)), body_of(&changed(Some("clerk"))));
    assert_eq!(named[..none.len()], none[..], "the first form, then the tail");
    assert_eq!(named[none.len()], 22, "the tag of the role");
    let Request::ChangeUser { role, .. } = Request::decode(b'U', &named).unwrap() else { panic!("not a ChangeUser") };
    assert_eq!(role.as_deref(), Some("clerk"));
    let mut twice = named.clone();
    twice.extend_from_slice(&named[none.len()..]);
    assert_eq!(kind_of(&Request::decode(b'U', &twice).unwrap_err()), FAILED, "the role twice");
}
