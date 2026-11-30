//! The examples of the chapters and pages whose sections other tests run
//! with setups of their own, the rest of each run here whole, and of the
//! pages of conventions, table options and databases, run as printed, as
//! ANN, the database's owner.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};

use super::{Client, Example, examples, examples_in, text_of};
use crate::common::Scratch;

/// A database ANN owns, of ANN's schema.
fn owned() -> Database {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The manual's page of conventions,
/// the chapters of lexical elements and of data types and the appendix of
/// table options run as printed, each in a database of its own.
#[test]
fn the_whole_chapters_run_as_printed() {
    for page in ["README.md", "sql/01-lexical.md", "sql/02-data-types.md", "appendix/g-table-options.md"] {
        assert!(Client::of(&owned(), "ANN").page(page) > 0, "{page} shows its examples' output");
    }
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The Operator's Guide's chapter of
/// databases runs as printed, of a database kept in a directory, so
/// INFORMATION_SCHEMA.FILES shows its files.
#[test]
fn the_database_chapter_runs_as_printed() {
    let scratch = Scratch::new("manual-databases");
    let db = Database::new();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let _opened = db.open_files(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    assert!(Client::of(&db, "ANN").page("operator/03-databases.md") > 0, "it shows its examples' output");
}

/// The sections of the Information Schema's chapter other tests run, the
/// clock or the statistics set as they need.
const RUN_APART: [&str; 4] = ["## What depends on what", "## The short name views", "## Column statistics", "## Graph statistics"];

/// Verifies: [ISO/IEC 9075:1992 §21] [DESIGN] RULES.md R-DOC-8. The
/// Information Schema's chapter, but for the sections run apart, runs as
/// printed. Its first two examples run as BOB, the second once ANN has
/// granted the roles and SELECT on STAFF its prose tells of, and the rest
/// as ANN. BOB then ends his transaction, and each example's maintenance is done before the next runs, so
/// the column store's rows are frozen as the chapter says.
#[test]
fn the_information_schema_chapter_runs_as_printed() {
    let page = "sql/07-information-schema.md";
    let text = text_of(page);
    let mut kept = String::new();
    for (n, part) in text.split("\n## ").enumerate() {
        let heading = format!("## {}", part.lines().next().unwrap_or_default());
        if n == 0 || !RUN_APART.contains(&heading.as_str()) {
            kept.push_str("\n## ");
            kept.push_str(part);
        }
    }
    let all = examples_in(&kept);
    let db = owned();
    db.create_user("BOB", b"x").unwrap();
    let (mut ann, mut bob) = (Client::of(&db, "ANN"), Client::of(&db, "BOB"));
    bob.run(page, &all[..1], None);
    ann.set_up(
        "CREATE TABLE STAFF (ID INTEGER, NAME VARCHAR(30)); CREATE ROLE CLERK; CREATE ROLE SENIOR; \
         GRANT SELECT ON STAFF TO CLERK; GRANT CLERK TO SENIOR; GRANT SENIOR TO BOB WITH ADMIN OPTION; COMMIT",
    );
    bob.run(page, &all[1..2], None);
    bob.set_up("COMMIT");
    for example in &all[2..] {
        ann.run(page, std::slice::from_ref(example), None);
        db.maintain().unwrap();
    }
    assert!(all.len() > 2, "it shows its examples' output");
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.10] RULES.md R-DOC-8. The examples
/// of ALTER TABLE but those of table STOCK, which another test runs, run
/// as printed, in one session, of the table STAFF its examples begin
/// with.
#[test]
fn the_alter_table_examples_run_as_printed() {
    let page = "sql/statements/alter-table.md";
    let rest: Vec<Example> =
        examples(page).into_iter().filter(|e| !matches!(e, Example::Sql { sql, .. } if sql.contains("STOCK"))).collect();
    let db = owned();
    let mut ann = Client::of(&db, "ANN");
    ann.set_up(
        "CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(30), SALARY DECIMAL(9,2)); \
         INSERT INTO STAFF VALUES (1, 'Ada', 7200), (2, 'Grace', 8100); COMMIT",
    );
    assert!(ann.run(page, &rest, None) > 0, "it shows its examples' output");
}
