//! The examples of the chapters and pages whose sections other tests run
//! with setups of their own, the rest of each run here whole, and of the
//! pages of conventions, table options and databases, run as printed, as
//! ANN, the database's owner.

use turborel::db::Database;

use super::{Client, Example, examples, examples_in, text_of};

/// A database ANN owns, of ANN's schema.
fn owned() -> Database {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The manual's page of conventions,
/// the chapters of lexical elements and of data types, the appendix of
/// table options and the Operator's Guide's chapter of databases run as
/// printed, each in a database of its own.
#[test]
fn the_whole_chapters_run_as_printed() {
    let pages = ["README.md", "sql/01-lexical.md", "sql/02-data-types.md", "appendix/g-table-options.md", "operator/03-databases.md"];
    for page in pages {
        assert!(Client::of(&owned(), "ANN").page(page) > 0, "{page} shows its examples' output");
    }
}

/// The sections of the Information Schema's chapter other tests run, the
/// clock or the statistics set as they need.
const RUN_APART: [&str; 4] = ["## What depends on what", "## The short name views", "## Column statistics", "## Graph statistics"];

/// Verifies: [ISO/IEC 9075:1992 §21] [DESIGN] RULES.md R-DOC-8. The
/// Information Schema's chapter, but for the sections run apart, runs as
/// printed, in one session.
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
    assert!(Client::of(&owned(), "ANN").run(page, &all, None) > 0, "it shows its examples' output");
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.10] RULES.md R-DOC-8. The examples
/// of ALTER TABLE but those of table STOCK, which another test runs, run
/// as printed, in one session.
#[test]
fn the_alter_table_examples_run_as_printed() {
    let page = "sql/statements/alter-table.md";
    let rest: Vec<Example> =
        examples(page).into_iter().filter(|e| !matches!(e, Example::Sql { sql, .. } if sql.contains("STOCK"))).collect();
    assert!(Client::of(&owned(), "ANN").run(page, &rest, None) > 0, "it shows its examples' output");
}
