//! The examples of names, queries, MERGE, schemas and the statements of
//! a session and its transactions, run as printed, as ANN.

use turborel::db::Database;

use super::objects::alone;
use super::{Client, examples};

/// ANN's schema alone.
const PLAIN: &str = "CREATE SCHEMA AUTHORIZATION ANN";

/// Verifies: [ISO/IEC 9075:1992 §5.4, §6.4, §16.1, §16.2] RULES.md
/// R-DOC-8. The SQL Reference Manual's chapter of names, and the
/// examples of SET CATALOG and SET SCHEMA, run as printed.
#[test]
fn the_name_examples_run_as_printed() {
    for page in ["sql/03-names.md", "sql/statements/set-catalog.md", "sql/statements/set-schema.md"] {
        alone(page, PLAIN, None);
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §14.12; ISO/IEC 9075:1992 §14.2, §14.3,
/// §16.5] RULES.md R-DOC-8. The examples of MERGE, SET CONSTRAINTS,
/// COMMIT, SET TIME ZONE and the User's Guide's chapter of datetimes run
/// as printed.
#[test]
fn the_merge_and_transaction_examples_run_as_printed() {
    let pages = [
        "sql/statements/merge.md",
        "sql/statements/set-constraints.md",
        "sql/statements/commit.md",
        "sql/statements/set-time-zone.md",
        "user/08-datetimes.md",
        "sql/statements/set-setting.md",
    ];
    for page in pages {
        alone(page, PLAIN, None);
    }
}

/// Verifies: [ISO/IEC 9075:1992 §14.1] RULES.md R-DOC-8. The examples of
/// SET TRANSACTION run as printed, of ACCOUNTS of one row.
#[test]
fn the_set_transaction_examples_run_as_printed() {
    let accounts = "CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE ACCOUNTS (ID INTEGER, BALANCE DECIMAL(9,2))";
    alone("sql/statements/set-transaction.md", accounts, Some("INSERT INTO ACCOUNTS VALUES (1, 100.00); COMMIT"));
}

/// Verifies: [X3.135-1986 §6.5, §8.10; ISO/IEC 9075:1992 §11.19] RULES.md
/// R-DOC-8. The examples of SELECT, then those of CREATE VIEW of its
/// table STAFF, run as printed, in one session.
#[test]
fn the_select_and_view_examples_run_as_printed() {
    let db = Database::new();
    db.schema(PLAIN).unwrap();
    let mut ann = Client::of(&db, "ANN");
    for page in ["sql/statements/select.md", "sql/statements/create-view.md"] {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §11.18, §11.20] RULES.md R-DOC-8. The
/// examples of DROP TABLE, of tables DEPT and EMP and a view ENG of EMP,
/// then those of DROP VIEW, run as printed, in one session.
#[test]
fn the_drop_table_and_view_examples_run_as_printed() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION ANN \
         CREATE TABLE DEPT (CODE CHAR(3) PRIMARY KEY) \
         CREATE TABLE EMP (ID INTEGER, DEPT CHAR(3) REFERENCES DEPT) \
         CREATE VIEW ENG AS SELECT ID FROM EMP WHERE DEPT = 'ENG'",
    )
    .unwrap();
    let mut ann = Client::of(&db, "ANN");
    for page in ["sql/statements/drop-table.md", "sql/statements/drop-view.md"] {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §11.1, §11.2] RULES.md R-DOC-8. The
/// examples of CREATE SCHEMA run as printed, and those of DROP SCHEMA,
/// of a schema SHOP of a table ITEMS and a view of it, as ANN, then as
/// BOB.
#[test]
fn the_schema_examples_run_as_printed() {
    alone("sql/statements/create-schema.md", PLAIN, None);
    let db = Database::new();
    db.schema(PLAIN).unwrap();
    db.schema("CREATE SCHEMA SHOP AUTHORIZATION ANN CREATE TABLE ITEMS (ID INTEGER) CREATE VIEW ALL_ITEMS AS SELECT ID FROM ITEMS")
        .unwrap();
    let page = "sql/statements/drop-schema.md";
    let all = examples(page);
    assert_eq!(Client::of(&db, "ANN").run(page, &all[..1], None), 1, "ANN's examples");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[1..], None), 1, "BOB's example");
}
