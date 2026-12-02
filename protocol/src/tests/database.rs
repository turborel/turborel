//! The database a Hello names, in its tail (RULES.md D1550).

use super::{FAILED, kind_of, request_round_trip};
use crate::capability::{self, Capabilities};
use crate::*;

/// A Hello as a client of `database` and `attributes` sends it.
fn hello(database: Option<&str>, attributes: Attributes) -> Request {
    Request::Hello {
        version: VERSION,
        user: "ANN".into(),
        mechanism: "trust".into(),
        initial: Vec::new(),
        capabilities: vec![capability::DATABASE.into()],
        attributes,
        database: database.map(str::to_owned),
        role: None,
    }
}

/// The body of `request`, its header taken off.
fn body_of(request: &Request) -> Vec<u8> {
    let mut bytes = Vec::new();
    request.encode(&mut bytes);
    bytes.split_off(HEADER)
}

/// Verifies: [EXTENSION] RULES.md D1550, D185. A Hello naming a database
/// reads back with it, with attributes before it or none; one naming none
/// is byte for byte the Hello of a client before the capability, its tail
/// empty; the capability is one of version 1's.
#[test]
fn a_hello_names_its_database_in_its_tail() {
    let named = hello(Some("sales"), Vec::new());
    request_round_trip(&named);
    request_round_trip(&hello(Some("\"Mixed Case\""), vec![("application".into(), "t".into())]));
    let Request::Hello { database, attributes, .. } = Request::decode(b'H', &body_of(&named)).unwrap() else { panic!("not a Hello") };
    assert_eq!((database.as_deref(), attributes.len()), (Some("sales"), 0));
    let none = body_of(&hello(None, Vec::new()));
    let longer = body_of(&named);
    assert_eq!(longer.len(), none.len() + 1 + 4 + "sales".len(), "a tag, a length and the name");
    assert_eq!(longer[..none.len()], none[..], "the first form, then the tag");
    assert_eq!(longer[none.len()], 21, "the tag of the database");
    assert!(Capabilities::all().has(capability::DATABASE));
}

/// Verifies: [EXTENSION] RULES.md D1550, D185. A Hello whose database
/// comes before its attributes, or twice, has its tail out of order, and
/// is a connection failure (SQLSTATE 08006).
#[test]
fn a_database_out_of_place_is_a_connection_failure() {
    let named = body_of(&hello(Some("s"), Vec::new()));
    let with = body_of(&hello(Some("s"), vec![("a".into(), "b".into())]));
    let first = named.len() - (1 + 4 + 1);
    let mut swapped = named[..first].to_vec();
    swapped.extend_from_slice(&named[first..]);
    swapped.extend_from_slice(&with[first..with.len() - (1 + 4 + 1)]);
    let e = Request::decode(b'H', &swapped).unwrap_err();
    assert_eq!(kind_of(&e), FAILED, "attributes after the database");
    let mut twice = named.clone();
    twice.extend_from_slice(&named[first..]);
    assert_eq!(kind_of(&Request::decode(b'H', &twice).unwrap_err()), FAILED, "the database twice");
}
