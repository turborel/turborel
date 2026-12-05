//! Unit tests of what a connection sends, read from the kinds of the
//! requests its scripted server was written. A commit in doubt is never
//! sent again (RULES.md D3534), and attributes past their bounds are never
//! sent (RULES.md D3532).

use turborel::error::{Code, SqlError, SqlState};

use super::*;
use crate::told::Offer;

/// The kinds of the requests the tests read back.
const HELLO: u8 = b'H';
const QUERY: u8 = b'Q';
const PREPARE: u8 = b'P';
const EXECUTE: u8 = b'E';

/// The Error of a commit in doubt, SQLCODE -922 and SQLSTATE 08007.
fn in_doubt() -> Vec<u8> {
    let e = SqlError::new(Code::InDoubt, "the commit record could not be synced").with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN);
    encoded(&[Reply::Error(Failure::from(&e))])
}

/// Verifies: [DESIGN] RULES.md D3534, D25. A COMMIT answered in doubt,
/// SQLCODE -922 and SQLSTATE 08007, fails with that answer and loses the
/// connection, and is never sent again. The one COMMIT is the only request
/// after Hello, and the statement after fails as the connection lost with
/// nothing sent. A commit that ends an Execute under autocommit is so too.
#[test]
fn a_commit_in_doubt_is_never_sent_again() {
    let stream = Scripted::new(vec![ready(&[]), in_doubt(), no_data()], true);
    let sent = Rc::clone(&stream.sent);
    let mut c = Connection::open(stream, "X", &mut Trust).unwrap();
    let failure = c.query("COMMIT").unwrap_err();
    assert_eq!((failure.sqlcode, failure.sqlstate.as_str()), (-922_i32, "08007"), "{failure:?}");
    assert!(c.is_lost(), "a commit in doubt ends the connection");
    assert_eq!(c.query("COMMIT").unwrap_err(), failure, "the next is told the loss");
    assert_eq!(*sent.borrow(), [HELLO, QUERY], "one COMMIT, never sent again");
    let prepared = encoded(&[Reply::Prepared { statement: 0, parameters: Vec::new(), columns: Vec::new(), called: None }]);
    let autocommitted = Scripted::new(vec![ready(&[]), prepared, in_doubt(), no_data()], true);
    let executed = Rc::clone(&autocommitted.sent);
    let mut d = Connection::open(autocommitted, "X", &mut Trust).unwrap();
    d.set_autocommit(true);
    let insert = d.prepare("INSERT INTO T VALUES (1)").unwrap();
    assert_eq!(d.execute(&insert, &[]).unwrap_err().sqlstate, "08007");
    assert!(d.execute(&insert, &[]).is_err());
    assert_eq!(*executed.borrow(), [HELLO, PREPARE, EXECUTE], "one Execute that ends the transaction");
}

/// Verifies: [DESIGN] RULES.md D3532, D191. Connection attributes past
/// their bounds, more than `MAX_ATTRIBUTES`, a name empty or longer than
/// `MAX_ATTRIBUTE_NAME` or a value longer than `MAX_ATTRIBUTE_VALUE`, refuse
/// the connection with SQLSTATE 08001 before Hello is sent, and those at
/// the bounds are sent. Query attributes past them are refused with
/// nothing sent and the connection kept. Regression test (R-TEST-7). The
/// client sent them, and the server failed the connection.
#[test]
fn attributes_past_their_bounds_are_never_sent() {
    use turborel_protocol::{MAX_ATTRIBUTE_NAME, MAX_ATTRIBUTE_VALUE, MAX_ATTRIBUTES};
    let at_bounds = || {
        let named = |i: usize| format!("{i:0>MAX_ATTRIBUTE_NAME$}");
        (0..MAX_ATTRIBUTES).map(|i| (named(i), "v".repeat(MAX_ATTRIBUTE_VALUE))).collect::<Vec<_>>()
    };
    let mut more = at_bounds();
    more.push(("x".into(), String::new()));
    let mut long_name = at_bounds();
    long_name[0].0.push('n');
    let mut long_value = at_bounds();
    long_value[0].1.push('v');
    let empty_name = vec![(String::new(), "v".to_owned())];
    for (what, attributes) in [("more", more), ("a long name", long_name), ("a long value", long_value), ("an empty name", empty_name)] {
        let stream = Scripted::new(vec![ready(&[])], true);
        let sent = Rc::clone(&stream.sent);
        let offer = Offer { attributes: attributes.clone(), ..Offer::default() };
        let failure = Connection::open_offering(stream, ("X", &mut Trust), offer).unwrap_err();
        assert_eq!(failure.sqlstate, "08001", "{what}: {failure:?}");
        assert!(sent.borrow().is_empty(), "{what}: nothing sent");
        let mut c = connected(&[turborel_protocol::capability::QUERY_ATTRIBUTES], vec![no_data()]);
        assert!(c.set_query_attributes(attributes).is_err(), "{what}");
        assert!(!c.is_lost(), "{what}: the connection kept");
        assert!(c.query("DELETE FROM T").is_ok(), "{what}: the next statement sent as ever");
    }
    let stream = Scripted::new(vec![ready(&[])], true);
    let sent = Rc::clone(&stream.sent);
    Connection::open_offering(stream, ("X", &mut Trust), Offer { attributes: at_bounds(), ..Offer::default() }).unwrap();
    assert_eq!(*sent.borrow(), [HELLO], "at the bounds, sent");
}
