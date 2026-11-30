//! The examples of the reference pages of statements, and of the other
//! pages no test of their own runs, run as printed. Each runs in a
//! database made as its page says, the objects it names as made before
//! made here first.

use turborel::db::Database;

use super::{Client, Example, examples};

/// A database whose owner is ANN, of ANN's schema and of the users
/// `others` too.
pub(super) fn owned(others: &[&str]) -> Database {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    for user in others {
        db.create_user(user, b"x").unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    db
}

/// Runs each of `statements` as `user` in `db`, each committed.
pub(super) fn given(db: &Database, user: &str, statements: &[&str]) {
    let session = db.session(user);
    for sql in statements {
        session.run(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        session.commit().unwrap();
    }
}

/// Runs the examples of `page`, the n-th by the client `turns[whose[n]]`,
/// each showing the output printed after it.
pub(super) fn by_turns(page: &str, turns: &mut [&mut Client], whose: &[usize]) {
    let all = examples(page);
    assert_eq!(all.len(), whose.len(), "{page} has as many examples as turns");
    for (n, turn) in whose.iter().enumerate() {
        turns[*turn].run(page, &all[n..=n], None);
    }
}

/// Runs every example of each of `pages`, in order, as ANN of `db`.
pub(super) fn ann_runs(db: &Database, pages: &[&str]) {
    let mut ann = Client::of(db, "ANN");
    for page in pages {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}

/// Runs `run` of each of `pages`, and fails once all have run if any
/// failed, naming them, so one run shows every page whose output differs.
pub(super) fn each(pages: &[&str], run: impl Fn(&str)) {
    let failed: Vec<&str> =
        pages.iter().copied().filter(|page| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(page))).is_err()).collect();
    assert!(failed.is_empty(), "these pages do not run as printed: {failed:?}");
}

/// The examples of `page` whose SQL holds `text`.
pub(super) fn with(page: &str, text: &str) -> Vec<Example> {
    examples(page).into_iter().filter(|e| matches!(e, Example::Sql { sql, .. } if sql.contains(text))).collect()
}

/// The domain MONEY and the table LEDGER of CREATE DOMAIN, with no row.
const LEDGER: [&str; 2] = [
    "CREATE DOMAIN MONEY AS DECIMAL(9,2) DEFAULT 0 CONSTRAINT NOT_NEGATIVE CHECK (VALUE >= 0)",
    "CREATE TABLE LEDGER (ENTRY INTEGER, AMOUNT MONEY)",
];

/// Verifies: [DESIGN] RULES.md R-DOC-8. The pages whose examples need
/// nothing made before them run as printed, as ANN, each in a database of
/// its own.
#[test]
fn the_pages_of_their_own_tables_run_as_printed() {
    let pages = [
        "sql/statements/alter-sequence.md",
        "sql/statements/commit.md",
        "sql/statements/create-collation.md",
        "sql/statements/create-domain.md",
        "sql/statements/create-module.md",
        "sql/statements/create-sequence.md",
        "sql/statements/drop-collation.md",
        "sql/statements/drop-module.md",
        "sql/statements/drop-sequence.md",
        "sql/statements/get-diagnostics.md",
        "sql/statements/into-property.md",
        "sql/statements/merge.md",
        "sql/statements/set-catalog.md",
        "sql/statements/set-collation.md",
        "sql/statements/set-constraints.md",
        "sql/statements/set-schema.md",
        "sql/statements/set-setting.md",
        "sql/statements/set-time-zone.md",
        "user/08-datetimes.md",
        "user/09-temporary-tables.md",
        "appendix/g-table-options.md",
    ];
    each(&pages, |page| ann_runs(&owned(&[]), &[page]));
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. SELECT's examples run as
/// printed, and then CREATE VIEW's of the table STAFF they make.
#[test]
fn the_select_and_view_examples_run_as_printed() {
    ann_runs(&owned(&[]), &["sql/statements/select.md", "sql/statements/create-view.md"]);
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of names run as
/// printed, of the tables STAFF and DEPT that Value Expressions and Query
/// Expressions make.
#[test]
fn the_names_examples_run_as_printed() {
    let db = owned(&[]);
    let mut ann = Client::of(&db, "ANN");
    let staff = with("sql/04-expressions.md", "CREATE TABLE STAFF");
    let dept = with("sql/06-queries.md", "CREATE TABLE DEPT");
    assert_eq!(ann.run("sql/04-expressions.md", &staff, None), 1, "Value Expressions makes STAFF");
    assert_eq!(ann.run("sql/06-queries.md", &dept, None), 1, "Query Expressions makes DEPT");
    assert!(ann.page("sql/03-names.md") > 0, "the chapter shows its examples' output");
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of ALTER DOMAIN,
/// CREATE ASSERTION, DROP ASSERTION and DROP DOMAIN run as printed, each
/// of the domain MONEY and the table LEDGER of CREATE DOMAIN, holding the
/// rows each page says.
#[test]
fn the_ledger_examples_run_as_printed() {
    let pages: [(&str, &[&str]); 4] = [
        ("sql/statements/alter-domain.md", &["INSERT INTO LEDGER VALUES (1, 50), (2, 2000)"]),
        ("sql/statements/create-assertion.md", &["INSERT INTO LEDGER (ENTRY) VALUES (1)"]),
        ("sql/statements/drop-assertion.md", &[]),
        ("sql/statements/drop-domain.md", &[]),
    ];
    let names: Vec<&str> = pages.iter().map(|(page, _)| *page).collect();
    each(&names, |page| {
        let db = owned(&[]);
        given(&db, "ANN", &LEDGER);
        given(&db, "ANN", pages.iter().find(|(p, _)| *p == page).map(|(_, rows)| *rows).unwrap_or_default());
        ann_runs(&db, &[page]);
    });
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of ALTER INDEX
/// and DROP INDEX run as printed, of the table STAFF and the indexes
/// CREATE INDEX makes of it.
#[test]
fn the_index_examples_run_as_printed() {
    for page in ["sql/statements/alter-index.md", "sql/statements/drop-index.md"] {
        let db = owned(&[]);
        given(
            &db,
            "ANN",
            &[
                "CREATE TABLE STAFF (ID INTEGER UNIQUE, NAME VARCHAR(30), DEPT CHAR(3))",
                "CREATE INDEX STAFF_DEPT ON STAFF (DEPT)",
                "CREATE INDEX STAFF_NAME ON STAFF (NAME) USING HASH",
            ],
        );
        ann_runs(&db, &[page]);
    }
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of DROP TABLE and
/// DROP VIEW run as printed, of the tables DEPT and EMP and the view ENG
/// of EMP.
#[test]
fn the_drop_table_and_view_examples_run_as_printed() {
    for page in ["sql/statements/drop-table.md", "sql/statements/drop-view.md"] {
        let db = owned(&[]);
        given(
            &db,
            "ANN",
            &[
                "CREATE TABLE DEPT (CODE CHAR(3) PRIMARY KEY)",
                "CREATE TABLE EMP (ID INTEGER, DEPT CHAR(3) REFERENCES DEPT)",
                "CREATE VIEW ENG AS SELECT ID, DEPT FROM EMP WHERE DEPT = 'ENG'",
            ],
        );
        ann_runs(&db, &[page]);
    }
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of SET TRANSACTION
/// run as printed, of a table ACCOUNTS of one row.
#[test]
fn the_set_transaction_examples_run_as_printed() {
    let db = owned(&[]);
    given(&db, "ANN", &["CREATE TABLE ACCOUNTS (ID INTEGER, BALANCE DECIMAL(9,2))", "INSERT INTO ACCOUNTS VALUES (1, 100.00)"]);
    ann_runs(&db, &["sql/statements/set-transaction.md"]);
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of DECLARE LOCAL
/// TEMPORARY TABLE run as printed, of a persistent table PERS, BOB a user.
#[test]
fn the_declared_table_examples_run_as_printed() {
    let db = owned(&["BOB"]);
    given(&db, "ANN", &["CREATE TABLE PERS (K INTEGER PRIMARY KEY)"]);
    ann_runs(&db, &["sql/statements/declare-local-temporary-table.md"]);
}

/// Verifies: [DESIGN] RULES.md R-DOC-8, D85. The examples of CREATE INDEX
/// run as printed, as ANN, of its table STAFF and a view V of it, with
/// GEOMETRY registered for its R-tree of locations.
#[test]
fn the_create_index_examples_run_as_printed() {
    let db = super::spatial_database();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION ANN \
         CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(30), DEPT CHAR(3)) \
         CREATE VIEW V AS SELECT ID FROM STAFF",
    )
    .unwrap();
    assert!(Client::of(&db, "ANN").page("sql/statements/create-index.md") > 0, "it shows its examples' output");
}
