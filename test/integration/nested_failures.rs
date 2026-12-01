//! [ISO/IEC 9075-2:2023 §15.21 GR6m] A failure within triggered actions
//! and procedures nested in one another is told once (RULES.md D71,
//! D1585). Each triggered action that fails raises SQLSTATE 09000 for the
//! condition that failed it, and the exception of the outermost names the
//! triggers of the chain and that condition, citing each rule once. A
//! procedure raises no exception of its own, so a chain of procedures
//! tells its failure as it was raised.

use turborel::db::{Database, Session};

/// A session of schema A.
fn session() -> Session {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
    db.session("A")
}

/// Verifies: [ISO/IEC 9075-2:2023 §15.21 GR6m] RULES.md D71, D1585. A
/// trigger that fires itself past the limit of nesting fails its statement
/// with SQLSTATE 09000 and SQLCODE -900, the message naming the trigger
/// once with its count and citing the rule once.
///
/// Regression test (R-TEST-7). It fails without the fix, where each level
/// wrapped the message of the one it nested, so the trigger and the rule
/// were told seventeen times over.
#[test]
fn a_trigger_nested_in_itself_past_the_limit_is_told_once() {
    let a = session();
    a.run("CREATE TABLE CHAIN (N INTEGER)").unwrap();
    a.run("CREATE TRIGGER AGAIN AFTER INSERT ON CHAIN REFERENCING NEW AS X FOR EACH ROW INSERT INTO CHAIN VALUES (X.N + 1)").unwrap();
    let e = a.run("INSERT INTO CHAIN VALUES (1)").unwrap_err();
    assert_eq!((e.sqlcode(), e.sqlstate().as_str()), (-900, "09000"));
    let told = e.described();
    assert!(
        told.starts_with("the triggered action of trigger A.AGAIN failed, nested in those of A.AGAIN 16 times: SQLSTATE 0A000: "),
        "{told}"
    );
    assert!(told.ends_with("A.AGAIN would nest deeper [ISO/IEC 9075-2:2023 §15.21 GR6m]"), "{told}");
    assert_eq!((told.matches("failed").count(), told.matches("GR6m").count()), (1, 1), "{told}");
}

/// Verifies: [ISO/IEC 9075-2:2023 §15.21 GR6m] RULES.md D1585. A failure in
/// the action of a trigger fired by another's is told once, naming the
/// trigger that failed, then the one it was nested in, with the SQLCODE
/// of the failure and its rule and GR6m each cited once.
///
/// Regression test (R-TEST-7). It fails without the fix, where the outer
/// trigger's exception wrapped the inner's whole message.
#[test]
fn a_failure_in_triggers_fired_in_turn_is_told_once() {
    let a = session();
    a.run("CREATE TABLE FIRED (N INTEGER)").unwrap();
    a.run("CREATE TABLE FIRING (N INTEGER)").unwrap();
    a.run("CREATE TRIGGER OUTER_T AFTER INSERT ON FIRED REFERENCING NEW AS X FOR EACH ROW INSERT INTO FIRING VALUES (X.N)").unwrap();
    a.run("CREATE TRIGGER INNER_T AFTER INSERT ON FIRING REFERENCING NEW AS X FOR EACH ROW INSERT INTO FIRED VALUES (1 / (X.N - X.N))")
        .unwrap();
    let e = a.run("INSERT INTO FIRED VALUES (7)").unwrap_err();
    assert_eq!((e.sqlcode(), e.sqlstate().as_str()), (-301, "09000"));
    assert_eq!(
        e.described(),
        "the triggered action of trigger A.INNER_T failed, nested in those of A.OUTER_T: SQLSTATE 22012: a divisor shall not be 0 \
         [X3.135-1986 §5.9 GR5] [ISO/IEC 9075-2:2023 §15.21 GR6m]"
    );
    assert_eq!(e.subject.as_deref().and_then(|s| s.trigger.clone()), Some(("A".to_owned(), "OUTER_T".to_owned())));
}

/// Verifies: [DESIGN] RULES.md D71, D1585. Procedures each calling the one
/// before nest no deeper than the limit, and the call past it is refused
/// with SQLCODE -900 and SQLSTATE 0A000, its message told once, as no
/// procedure raises a condition of its own for it.
#[test]
fn procedures_nested_past_the_limit_are_told_once() {
    let a = session();
    a.run("CREATE PROCEDURE P0 () CONTAINS SQL BEGIN END").unwrap();
    let mut refused = None;
    for k in 1..=17_u32 {
        let made = a.run(&format!("CREATE PROCEDURE P{k} () CONTAINS SQL CALL P{}()", k - 1));
        if let Err(e) = made.and_then(|_| a.run(&format!("CALL P{k}()"))) {
            refused = Some(e);
            break;
        }
    }
    let e = refused.expect("a call past the limit is refused");
    assert_eq!((e.sqlcode(), e.sqlstate().as_str()), (-900, "0A000"));
    let told = e.described();
    assert_eq!((told.matches("nest at most").count(), told.matches("failed").count()), (1, 0), "{told}");
}
