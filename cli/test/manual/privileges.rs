//! The examples of users, roles, privileges and the statements only the
//! database's owner runs, run as printed. ANN owns each database, and its
//! other users run the examples their pages say they run.

use turborel::db::Database;

use super::{Client, Example, examples, examples_in, text_of};
use crate::common::Scratch;

/// The heading of the sections of USAGE on the character set, of GRANT's
/// and REVOKE's pages, which run in a database of their own.
const SECTION: &str = "### USAGE on the character set";

/// \[EXTENSION\] The heading of the sections of privileges on a schema's
/// future objects, of GRANT's and REVOKE's pages, which run in a database
/// of their own (RULES.md D3030).
const FUTURE: &str = "### Privileges on a schema's future objects";

/// \[EXTENSION\] The heading of the sections of privileges on every
/// schema's future objects, of GRANT's and REVOKE's pages, which run in a
/// database of their own (RULES.md D3250).
const WIDE: &str = "### Privileges on every schema's future objects";

/// The examples of `page` in its section headed `heading`, up to the
/// next heading.
fn subsection(page: &str, heading: &str) -> Vec<Example> {
    let text = text_of(page);
    let (_, from) = text.split_once(&format!("\n{heading}\n")).unwrap_or_else(|| panic!("{page} has no {heading}"));
    examples_in(from.split("\n#").next().unwrap_or_default())
}

/// The examples of `page` before its section of USAGE on the character
/// set.
fn before_section(page: &str) -> Vec<Example> {
    let text = text_of(page);
    examples_in(text.split_once(&format!("\n{SECTION}\n")).map_or(text.as_str(), |(before, _)| before))
}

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

/// Runs the examples `all` of `page` in order, in `turns`, each given as
/// which of `clients`, ANN, BOB and CAROL, runs it and how many examples
/// it runs. It returns how many ran.
fn turns(page: &str, all: &[Example], clients: &mut [Client], turns: &[(usize, usize)]) -> usize {
    let mut from = 0;
    for &(client, count) in turns {
        from += clients[client].run(page, &all[from..from + count], None);
    }
    assert_eq!(from, all.len(), "{page}: each example is run");
    from
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D43, D1485, D2600, D2734,
/// D2735, D3382. The examples of CREATE USER, of the role CLERK, then as BOB,
/// then of limits, of certificates and of a default role as ANN, and those
/// of ALTER USER and DROP USER, run as printed, DROP USER's with the node
/// pinning BOB (D3382).
#[test]
fn the_user_examples_run_as_printed() {
    let db = owned(&["BOB"], &[]);
    let mut c = [Client::of(&db, "ANN"), Client::of(&db, "BOB")];
    c[0].set_up("CREATE ROLE CLERK; COMMIT");
    let page = "sql/statements/create-user.md";
    turns(page, &examples(page), &mut c, &[(0, 1), (1, 1), (0, 3)]);
    for page in ["sql/statements/alter-user.md", "sql/statements/drop-user.md"] {
        let db = owned(&["BOB", "CAROL"], &[]);
        db.set_setting("USERS.PINNED", &turborel::value::Value::Char("BOB".into())).unwrap();
        assert!(Client::of(&db, "ANN").page(page) > 0, "{page} shows its examples' output");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.4] RULES.md R-DOC-8. The examples of
/// CREATE ROLE run as printed, as ANN, then BOB, then ANN once BOB may
/// create a role and has created AUDITOR, as the page says.
#[test]
fn the_create_role_examples_run_as_printed() {
    let db = owned(&["BOB", "CAROL"], &[]);
    let mut c = [Client::of(&db, "ANN"), Client::of(&db, "BOB")];
    let page = "sql/statements/create-role.md";
    let all = examples(page);
    turns(page, &all[..2], &mut c, &[(0, 1), (1, 1)]);
    c[0].set_up("ALTER USER BOB CREATE ROLE; COMMIT");
    c[1].set_up("ROLLBACK; CREATE ROLE AUDITOR; COMMIT");
    assert_eq!(c[0].run(page, &all[2..], None), 1, "ANN's last example");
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
    let (_db, mut c) = staffed();
    c[0].set_up(&clerk(" WITH GRANT OPTION"));
    let page = "sql/statements/drop-role.md";
    turns(page, &examples(page), &mut c, &[(1, 1), (0, 1), (2, 1)]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §19.3] RULES.md R-DOC-8. The examples
/// of SET ROLE run as printed, as BOB, then CAROL, of the role CLERK ANN
/// granted SELECT on STAFF, and granted to BOB.
#[test]
fn the_set_role_examples_run_as_printed() {
    let (_db, mut c) = staffed();
    c[0].set_up(&clerk(""));
    let page = "sql/statements/set-role.md";
    turns(page, &examples(page), &mut c, &[(1, 1), (2, 1)]);
}

/// Verifies: [ISO/IEC 9075:1992 §11.36, §11.37; ISO/IEC 9075-2:2023
/// §12.5, §12.7] RULES.md R-DOC-8. The examples of GRANT run as printed,
/// as ANN and BOB in the page's turns, then those of REVOKE, of what they
/// granted. BOB's view STAFF_NAMES, ANN's collation FOLD BOB may use and
/// BOB's table FRIENDS of it are made as REVOKE's page says. The sections
/// of USAGE on the character set run apart.
#[test]
fn the_grant_and_revoke_examples_run_as_printed() {
    let (_db, mut c) = staffed();
    let page = "sql/statements/grant.md";
    let all = before_section(page);
    turns(page, &all, &mut c, &[(0, 1), (1, 1), (0, 4), (1, 1)]);
    c[1].set_up("CREATE VIEW STAFF_NAMES AS SELECT NAME FROM ANN.STAFF; COMMIT");
    let page = "sql/statements/revoke.md";
    let all = before_section(page);
    assert_eq!(c[0].run(page, &all[..1], None), 1, "ANN's privileges of tables");
    c[0].set_up("CREATE COLLATION FOLD FOR SQL_TEXT FROM CASE_INSENSITIVE NO PAD; GRANT USAGE ON COLLATION ANN.FOLD TO BOB; COMMIT");
    c[1].set_up("CREATE TABLE FRIENDS (N VARCHAR(20) COLLATE ANN.FOLD UNIQUE); INSERT INTO FRIENDS VALUES ('Bob'); COMMIT");
    turns(page, &all[1..], &mut c, &[(0, 1), (1, 1), (0, 1), (2, 1)]);
}

/// Verifies: [ISO/IEC 9075:1992 §16.4] [EXTENSION] RULES.md R-DOC-8. The
/// examples of SET SESSION AUTHORIZATION run as printed, as ANN, then
/// BOB, then ANN, who created the role CLERK. Those of SET DATABASE run as
/// ANN, in a session of its own, then BOB.
#[test]
fn the_owners_statement_examples_run_as_printed() {
    let db = owned(&["BOB"], &[]);
    let mut c = [Client::of(&db, "ANN"), Client::of(&db, "BOB")];
    c[0].set_up("CREATE ROLE CLERK; COMMIT");
    let page = "sql/statements/set-session-authorization.md";
    turns(page, &examples(page), &mut c, &[(0, 1), (1, 1), (0, 2)]);
    // ANN's session now runs as BOB, so SET DATABASE runs in another.
    let mut c = [Client::of(&db, "ANN"), Client::of(&db, "BOB")];
    let page = "sql/statements/set-database.md";
    turns(page, &examples(page), &mut c, &[(0, 1), (1, 1)]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.2, §12.7] RULES.md R-DOC-8, D1445.
/// GRANT's and REVOKE's sections of USAGE on SQL_TEXT run as printed, as
/// ANN. Each grant and revoke is warned of (SQLSTATE 01007, 01006), a
/// character set but SQL_TEXT is refused (SQLCODE -900), and PUBLIC's
/// privilege, not grantable, is the only one shown.
#[test]
fn the_character_set_grants_run_as_printed() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let mut ann = Client::of(&db, "ANN");
    let scratch = Scratch::new("manual-character-set-usage");
    for page in ["sql/statements/grant.md", "sql/statements/revoke.md"] {
        assert!(ann.run(page, &subsection(page, SECTION), Some(&scratch)) > 0, "{page} shows the section's examples");
    }
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D3030, D3032, D3033, D3034.
/// GRANT's section of privileges on a schema's future objects runs as
/// printed, as ANN, BOB, ANN and CAROL, then REVOKE's, as ANN and CAROL.
#[test]
fn the_future_privilege_examples_run_as_printed() {
    let (_db, mut c) = staffed();
    let page = "sql/statements/grant.md";
    turns(page, &subsection(page, FUTURE), &mut c, &[(0, 1), (1, 1), (0, 1), (2, 1)]);
    let page = "sql/statements/revoke.md";
    turns(page, &subsection(page, FUTURE), &mut c, &[(0, 1), (2, 1)]);
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D3250, D3251, D3252, D3255.
/// GRANT's section of privileges on every schema's future objects runs as
/// printed, as ANN, BOB and CAROL, then REVOKE's, as ANN, BOB and CAROL.
#[test]
fn the_wide_future_privilege_examples_run_as_printed() {
    let (_db, mut c) = staffed();
    for page in ["sql/statements/grant.md", "sql/statements/revoke.md"] {
        turns(page, &subsection(page, WIDE), &mut c, &[(0, 1), (1, 1), (2, 1)]);
    }
}
