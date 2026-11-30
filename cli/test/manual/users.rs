//! The examples of the pages of users, roles, schemas and the database's
//! own settings, run as printed, each by the user its page says runs it.

use super::Client;
use super::pages::{ann_runs, by_turns, each, given, owned};

/// The table STAFF of one row, Ada, that the pages of roles read.
const STAFF: [&str; 2] = ["CREATE TABLE STAFF (ID INTEGER, NAME VARCHAR(30))", "INSERT INTO STAFF VALUES (1, 'Ada')"];

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of ALTER USER,
/// DROP USER, CREATE SCHEMA and the Operator's Guide's of databases, of
/// users and of diagnostics run as printed, by ANN, the database's owner, of the users
/// BOB and CAROL.
#[test]
fn the_owners_pages_run_as_printed() {
    let pages = [
        "sql/statements/alter-user.md",
        "sql/statements/drop-user.md",
        "sql/statements/create-schema.md",
        "operator/03-databases.md",
        "operator/05-users.md",
        "operator/08-diagnostics.md",
    ];
    each(&pages, |page| ann_runs(&owned(&["BOB", "CAROL"]), &[page]));
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of CREATE USER
/// run as printed, by ANN, the database's owner, of the user BOB and the
/// role CLERK, and then by BOB.
#[test]
fn the_create_user_examples_run_as_printed() {
    let db = owned(&["BOB"]);
    given(&db, "ANN", &["CREATE ROLE CLERK"]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    by_turns("sql/statements/create-user.md", &mut [&mut ann, &mut bob], &[0, 1]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.4] RULES.md R-DOC-8. The examples of
/// CREATE ROLE run as printed, by ANN, the database's owner, and by BOB,
/// of the users BOB and CAROL.
#[test]
fn the_create_role_examples_run_as_printed() {
    let db = owned(&["BOB", "CAROL"]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    by_turns("sql/statements/create-role.md", &mut [&mut ann, &mut bob], &[0, 1, 0, 1, 0]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.3] RULES.md R-DOC-8. The examples of
/// SET ROLE run as printed, by BOB, granted the role CLERK that may read
/// ANN's STAFF, and by CAROL, granted none.
#[test]
fn the_set_role_examples_run_as_printed() {
    let db = owned(&["BOB", "CAROL"]);
    given(&db, "ANN", &STAFF);
    given(&db, "ANN", &["CREATE ROLE CLERK", "GRANT SELECT ON STAFF TO CLERK", "GRANT CLERK TO BOB"]);
    let (mut bob, mut carol) = (Client::of(&db, "BOB"), Client::of(&db, "CAROL"));
    by_turns("sql/statements/set-role.md", &mut [&mut bob, &mut carol], &[0, 1]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.6] RULES.md R-DOC-8. The examples of
/// DROP ROLE run as printed: BOB grants on as CLERK, ANN drops the role,
/// and CAROL's privilege goes with it.
#[test]
fn the_drop_role_examples_run_as_printed() {
    let db = owned(&["BOB", "CAROL"]);
    given(&db, "ANN", &STAFF);
    given(&db, "ANN", &["CREATE ROLE CLERK", "GRANT SELECT ON STAFF TO CLERK WITH GRANT OPTION", "GRANT CLERK TO BOB"]);
    let (mut ann, mut bob, mut carol) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"), Client::of(&db, "CAROL"));
    by_turns("sql/statements/drop-role.md", &mut [&mut ann, &mut bob, &mut carol], &[1, 0, 2]);
}

/// Verifies: [ISO/IEC 9075:1992 §16.4] RULES.md R-DOC-8. The examples of
/// SET SESSION AUTHORIZATION run as printed, by ANN, the database's owner,
/// granted the role CLERK, and by BOB.
#[test]
fn the_session_authorization_examples_run_as_printed() {
    let db = owned(&["BOB"]);
    given(&db, "ANN", &["CREATE ROLE CLERK"]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    by_turns("sql/statements/set-session-authorization.md", &mut [&mut ann, &mut bob], &[0, 1, 0, 0]);
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of SET DATABASE
/// run as printed, by ANN, the database's owner, and by BOB.
#[test]
fn the_set_database_examples_run_as_printed() {
    let db = owned(&["BOB"]);
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    by_turns("sql/statements/set-database.md", &mut [&mut ann, &mut bob], &[0, 1]);
}

/// Verifies: [ISO/IEC 9075:1992 §11.2] RULES.md R-DOC-8. The examples of
/// DROP SCHEMA run as printed, by ANN, of a schema SHOP of a table ITEMS
/// and a view of it, and by BOB.
#[test]
fn the_drop_schema_examples_run_as_printed() {
    let db = owned(&["BOB"]);
    db.schema("CREATE SCHEMA SHOP AUTHORIZATION ANN CREATE TABLE ITEMS (ID INTEGER) CREATE VIEW LISTED AS SELECT ID FROM ITEMS").unwrap();
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    by_turns("sql/statements/drop-schema.md", &mut [&mut ann, &mut bob], &[0, 1]);
}
