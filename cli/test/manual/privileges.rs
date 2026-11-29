//! The examples of users, roles, privileges and the statements only the
//! database's owner runs, run as printed. ANN owns each database, and its
//! other users run the examples their pages say they run.

use turborel::db::Database;

use super::{Client, Example, examples};

/// A database ANN owns, of the users `others` besides, and the schemas
/// `schemas` define.
fn owned(others: &[&str], schemas: &[&str]) -> Database {
    let db = Database::new();
    for user in std::iter::once(&"ANN").chain(others) {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("ANN").unwrap();
    for schema in schemas {
        db.schema(schema).unwrap();
    }
    db
}

/// ANN's table STAFF of one row, Ada's.
const STAFF: &str = "CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(30), SALARY DECIMAL(9,2))";

/// A database ANN owns, of the users BOB and CAROL, ANN's STAFF holding
/// Ada's row, and ANN's clients and BOB's and CAROL's.
fn staffed() -> (Database, [Client; 3]) {
    let db = owned(&["BOB", "CAROL"], &[STAFF, "CREATE SCHEMA AUTHORIZATION BOB"]);
    let mut ann = Client::of(&db, "ANN");
    ann.set_up("INSERT INTO STAFF VALUES (1, 'Ada', 7200); COMMIT");
    let clients = [ann, Client::of(&db, "BOB"), Client::of(&db, "CAROL")];
    (db, clients)
}

/// Runs the examples `turns` of `page` in order, each given as the client
/// that runs it and how many examples it runs. It returns how many ran.
fn turns(page: &str, all: &[Example], turns: &mut [(&mut Client, usize)]) -> usize {
    let mut from = 0;
    for (client, count) in turns {
        from += client.run(page, &all[from..from + *count], None);
    }
    assert_eq!(from, all.len(), "{page}: each example is run");
    from
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D43. The examples of CREATE
/// USER, of the role CLERK, then as BOB, and those of ALTER USER and DROP
/// USER, run as printed.
#[test]
fn the_user_examples_run_as_printed() {
    let db = owned(&["BOB"], &[]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    ann.set_up("CREATE ROLE CLERK; COMMIT");
    let page = "sql/statements/create-user.md";
    turns(page, &examples(page), &mut [(&mut ann, 1), (&mut bob, 1)]);
    for page in ["sql/statements/alter-user.md", "sql/statements/drop-user.md"] {
        let db = owned(&["BOB", "CAROL"], &[]);
        assert!(Client::of(&db, "ANN").page(page) > 0, "{page} shows its examples' output");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.4] RULES.md R-DOC-8. The examples of
/// CREATE ROLE run as printed, as ANN, then BOB, then ANN once BOB may
/// create a role and has created AUDITOR, as the page says.
#[test]
fn the_create_role_examples_run_as_printed() {
    let db = owned(&["BOB", "CAROL"], &[]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    let page = "sql/statements/create-role.md";
    let all = examples(page);
    turns(page, &all[..2], &mut [(&mut ann, 1), (&mut bob, 1)]);
    ann.set_up("ALTER USER BOB CREATE ROLE; COMMIT");
    bob.set_up("ROLLBACK; CREATE ROLE AUDITOR; COMMIT");
    assert_eq!(ann.run(page, &all[2..], None), 1, "ANN's last example");
}

/// The role CLERK ANN grants SELECT on STAFF, with `option`, and grants
/// to BOB.
fn clerk(option: &str) -> String {
    format!("CREATE ROLE CLERK; GRANT SELECT ON STAFF TO CLERK{option}; GRANT CLERK TO BOB; COMMIT")
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.6] RULES.md R-DOC-8. The examples
/// of DROP ROLE run as printed, as BOB, ANN and CAROL, of the role CLERK
/// ANN granted SELECT on STAFF with grant option, and granted to BOB.
#[test]
fn the_drop_role_examples_run_as_printed() {
    let (_db, [mut ann, mut bob, mut carol]) = staffed();
    ann.set_up(&clerk(" WITH GRANT OPTION"));
    let page = "sql/statements/drop-role.md";
    turns(page, &examples(page), &mut [(&mut bob, 1), (&mut ann, 1), (&mut carol, 1)]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.3] RULES.md R-DOC-8. The examples
/// of SET ROLE run as printed, as BOB, then CAROL, of the role CLERK ANN
/// granted SELECT on STAFF, and granted to BOB.
#[test]
fn the_set_role_examples_run_as_printed() {
    let (_db, [mut ann, mut bob, mut carol]) = staffed();
    ann.set_up(&clerk(""));
    let page = "sql/statements/set-role.md";
    turns(page, &examples(page), &mut [(&mut bob, 1), (&mut carol, 1)]);
}

/// Verifies: [ISO/IEC 9075:1992 §11.36, §11.37; ISO/IEC 9075-2:2023
/// §12.5, §12.7] RULES.md R-DOC-8. The examples of GRANT run as printed,
/// as ANN and BOB in the page's turns, then those of REVOKE, of what they
/// granted. BOB's view STAFF_NAMES, ANN's collation FOLD BOB may use and
/// BOB's table FRIENDS of it are made as REVOKE's page says.
#[test]
fn the_grant_and_revoke_examples_run_as_printed() {
    let (_db, [mut ann, mut bob, mut carol]) = staffed();
    let page = "sql/statements/grant.md";
    let all = examples(page);
    turns(page, &all, &mut [(&mut ann, 1), (&mut bob, 1), (&mut ann, 4), (&mut bob, 1)]);
    bob.set_up("CREATE VIEW STAFF_NAMES AS SELECT NAME FROM ANN.STAFF; COMMIT");
    let page = "sql/statements/revoke.md";
    let all = examples(page);
    assert_eq!(ann.run(page, &all[..1], None), 1, "ANN's privileges of tables");
    ann.set_up("CREATE COLLATION FOLD FOR SQL_TEXT FROM CASE_INSENSITIVE NO PAD; GRANT USAGE ON COLLATION ANN.FOLD TO BOB; COMMIT");
    bob.set_up("CREATE TABLE FRIENDS (N VARCHAR(20) COLLATE ANN.FOLD UNIQUE); INSERT INTO FRIENDS VALUES ('Bob'); COMMIT");
    turns(page, &all[1..], &mut [(&mut ann, 1), (&mut bob, 1), (&mut ann, 1), (&mut carol, 1)]);
}

/// Verifies: [ISO/IEC 9075:1992 §16.4] [EXTENSION] RULES.md R-DOC-8. The
/// examples of SET SESSION AUTHORIZATION run as printed, as ANN, then
/// BOB, then ANN, who created the role CLERK. Those of SET DATABASE run as
/// ANN, then BOB.
#[test]
fn the_owners_statement_examples_run_as_printed() {
    let db = owned(&["BOB"], &[]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    ann.set_up("CREATE ROLE CLERK; COMMIT");
    let page = "sql/statements/set-session-authorization.md";
    turns(page, &examples(page), &mut [(&mut ann, 1), (&mut bob, 1), (&mut ann, 2)]);
    let page = "sql/statements/set-database.md";
    turns(page, &examples(page), &mut [(&mut ann, 1), (&mut bob, 1)]);
}
