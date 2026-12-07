//! `\dump` (RULES.md D4169) writes a database's script to a file, its
//! rows as INSERTs or as files beside it, and the program runs the file
//! back into an empty database, which then holds the same rows.

use std::path::Path;

use turborel::db::Database;

use crate::common::{Scratch, script, start};

/// The owner of each database, the user the program signs in as.
const OWNER: &str = "X";

/// An empty database owned by X.
fn owned() -> Database {
    let db = Database::new();
    db.create_user(OWNER, b"secret").unwrap();
    db.set_owner(OWNER).unwrap();
    db
}

/// A database owned by X whose schema S holds T and U, U's rows
/// referencing T's, and a function whose body holds a semicolon.
fn database() -> Database {
    let db = owned();
    let s = db.session(OWNER);
    for sql in [
        "CREATE SCHEMA S",
        "CREATE TABLE S.T (K INTEGER PRIMARY KEY, V VARCHAR(20))",
        "CREATE TABLE S.U (K INTEGER PRIMARY KEY, T INTEGER REFERENCES S.T)",
        "CREATE FUNCTION S.TWICE (N INTEGER) RETURNS INTEGER CONTAINS SQL BEGIN DECLARE M INTEGER; SET M = N * 2; RETURN M; END",
        "INSERT INTO S.T VALUES (1, 'one, \"1\"'), (2, NULL), (3, 'three')",
        "CREATE SCHEMA E",
        "CREATE TABLE E.BLANK (K INTEGER PRIMARY KEY, V VARCHAR(5))",
        "INSERT INTO E.BLANK VALUES (1, ''), (2, NULL)",
        "INSERT INTO S.U VALUES (10, 1), (20, 2)",
    ] {
        s.direct(sql).map(drop).unwrap();
    }
    s.commit().unwrap();
    db
}

/// The rows `sql` gives of `db`, each joined by commas.
fn rows_of(db: &Database, sql: &str) -> Vec<String> {
    turborel_test_support::database::rows(&db.session(OWNER), sql).unwrap()
}

/// Runs the file `path` by the program into a new database, and gives it.
fn run_back(path: &Path) -> Database {
    let copy = owned();
    let server = start(&copy, &[]);
    let ran = script(&server, &["-f", &path.display().to_string()], "");
    assert!(ran.err.is_empty(), "{}\n{}", ran.err, std::fs::read_to_string(path).unwrap());
    copy
}

/// Verifies: [EXTENSION] RULES.md D4169, D4160, D4167. `\dump` writes the
/// definitions alone, with INSERTs, or with each table's rows in a CSV or
/// text file beside the script and `\import` of it. A routine's body that
/// holds a semicolon is ended by another delimiter. Each script, run back
/// by the program into an empty database, makes the same tables, rows and
/// function, an empty string kept apart from a null but by the text dump
/// of one schema.
#[test]
fn a_dump_runs_back_into_an_empty_database() {
    let db = database();
    let server = start(&db, &[]);
    let scratch = Scratch::new("cli-dumped");
    let (plain, inserts, csv, text) = (scratch.path("d.sql"), scratch.path("i.sql"), scratch.path("c.sql"), scratch.path("t.sql"));
    let commands = format!(
        "\\dump {}\n\\dump {} inserts\n\\dump {} csv\n\\dump {} text schema S\n",
        plain.display(),
        inserts.display(),
        csv.display(),
        text.display()
    );
    let ran = script(&server, &[], &commands);
    assert!(ran.err.is_empty(), "{}", ran.err);
    assert_eq!(ran.out.lines().filter(|l| l.starts_with("OK, ") && l.ends_with(" statements written")).count(), 4, "{}", ran.out);
    let written = std::fs::read_to_string(&plain).unwrap();
    assert!(written.contains("\\delimiter //\n") && written.contains("\\delimiter ;\n"), "{written}");
    assert!(!written.contains("INSERT"), "no rows without asking");
    assert!(std::fs::read_to_string(&csv).unwrap().contains("\\import \"S\".\"T\" "));
    let tables = ["SELECT K, V FROM S.T ORDER BY K", "SELECT K, T FROM S.U ORDER BY K", "VALUES S.TWICE(21)"];
    let empty = run_back(&plain);
    assert_eq!(rows_of(&empty, "SELECT COUNT(*) FROM S.T"), ["0"]);
    assert_eq!(rows_of(&empty, "VALUES S.TWICE(21)"), ["42"]);
    // A text file has no way to hold an empty string apart from the null
    // text, so the text dump is of S alone, and E's empty string goes by
    // the others.
    let blank = "SELECT K, V, V IS NULL FROM E.BLANK ORDER BY K";
    for (file, whole) in [(&inserts, true), (&csv, true), (&text, false)] {
        let copy = run_back(file);
        for sql in tables.iter().chain(whole.then_some(&blank)) {
            assert_eq!(rows_of(&copy, sql), rows_of(&db, sql), "{sql} of {}", file.display());
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D4169. `\dump` in a transaction is
/// refused, and leaves the transaction as it was.
#[test]
fn a_dump_runs_outside_a_transaction() {
    let db = database();
    let server = start(&db, &[]);
    let scratch = Scratch::new("cli-dumped-tx");
    let commands = format!("\\set AUTOCOMMIT off\nSELECT 1 FROM S.T WHERE K = 1;\n\\dump {}\n", scratch.path("x.sql").display());
    let ran = script(&server, &[], &commands);
    assert!(ran.err.contains("\\dump runs outside a transaction"), "{}", ran.err);
}
