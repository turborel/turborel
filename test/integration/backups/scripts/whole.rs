//! The statement as a whole (RULES.md D4160 to D4167). It is the owner's
//! or a backup's, reads one snapshot while writers go on, scripts the
//! schemas it names alone, writes rows as INSERTs or as the queries of
//! files, and adds foreign keys after the rows, so tables that reference
//! each other are remade with their rows.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::db::{Database, Direct};
use turborel::error::{Code, SqlState};

use super::{OWNER, owned, remade, replay, same, script, script_rows};
use crate::common::rows;

/// `sql`, each statement run by OWNER of `db` and committed.
fn made(db: &Database, sql: &[&str]) {
    let s = db.session(OWNER);
    for statement in sql {
        s.direct(statement).map(drop).unwrap();
    }
    s.commit().unwrap();
}

/// The one value `sql` gives in `db`, read by OWNER.
fn one(db: &Database, sql: &str) -> String {
    rows(&db.session(OWNER), sql).unwrap().remove(0)
}

/// Verifies: [EXTENSION] RULES.md D4161, D4167. A script taken while a
/// writer moves amounts between two rows, logging each move in another
/// table in the same transaction, holds the rows of one snapshot. The
/// total is whole and the log counts exactly the moves its rows show.
#[test]
fn a_script_reads_one_snapshot_while_writers_go_on() {
    let db = owned();
    made(
        &db,
        &[
            "CREATE SCHEMA S",
            "CREATE TABLE S.A (ID INTEGER PRIMARY KEY, BAL INTEGER NOT NULL)",
            "CREATE TABLE S.MOVES (N INTEGER PRIMARY KEY)",
            "INSERT INTO S.A VALUES (1, 500), (2, 500)",
        ],
    );
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (db, stop) = (db.clone(), Arc::clone(&stop));
        std::thread::spawn(move || {
            let s = db.session(OWNER);
            let mut n = 0;
            while !stop.load(Ordering::Relaxed) && n < 400 {
                n += 1;
                s.direct("UPDATE S.A SET BAL = BAL - 1 WHERE ID = 1").map(drop).unwrap();
                s.direct("UPDATE S.A SET BAL = BAL + 1 WHERE ID = 2").map(drop).unwrap();
                s.direct(&format!("INSERT INTO S.MOVES VALUES ({n})")).map(drop).unwrap();
                s.commit().unwrap();
            }
        })
    };
    let reader = db.session(OWNER);
    let scripts: Vec<Vec<String>> = (0..5).map(|_| script(&reader, "WITH DATA")).collect();
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    for statements in &scripts {
        let copy = owned();
        replay(&copy, statements);
        assert_eq!(one(&copy, "SELECT SUM(BAL) FROM S.A"), "1000", "the total is whole");
        let moved = one(&copy, "SELECT 500 - BAL FROM S.A WHERE ID = 1");
        assert_eq!(one(&copy, "SELECT COUNT(*) FROM S.MOVES"), moved, "each move logged, and no other");
    }
}

/// Verifies: [EXTENSION] RULES.md D4164. SCHEMA names the schemas
/// scripted. The script makes their objects alone, and nothing of the
/// database's own, as its users. A schema named twice, or none there, is
/// refused.
#[test]
fn a_script_of_named_schemas_holds_theirs_alone() {
    let db = owned();
    db.create_user("BOB", b"x").unwrap();
    made(&db, &["CREATE SCHEMA S", "CREATE TABLE S.T (K INTEGER)", "CREATE SCHEMA R", "CREATE TABLE R.U (K INTEGER)"]);
    let found = script_rows(&db.session(OWNER), "SCHEMA R");
    assert!(found.iter().any(|row| row[2] == "R"), "R is written: {found:?}");
    for row in &found {
        assert!(row[2] == "R" || row[2] == "NULL", "of R alone: {row:?}");
        assert!(!row[4].contains("USER"), "no user: {row:?}");
    }
    let copy = owned();
    replay(&copy, &found.into_iter().map(|mut r| r.pop().unwrap()).collect::<Vec<_>>());
    assert_eq!(one(&copy, "SELECT COUNT(*) FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = 'R'"), "1");
    assert_eq!(one(&copy, "SELECT COUNT(*) FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'S'"), "0");
    let s = db.session(OWNER);
    let twice = s.direct("SCRIPT DATABASE SCHEMA R, R").map(drop).unwrap_err();
    assert_eq!(twice.code, Code::SyntaxRule);
    let none = s.direct("SCRIPT DATABASE SCHEMA NOPE").map(drop).unwrap_err();
    assert_eq!((none.code, none.sqlstate()), (Code::SyntaxRule, SqlState::INVALID_SCHEMA_NAME));
}

/// Verifies: [EXTENSION] RULES.md D4162, D4160. Only the owner, or a
/// holder of BACKUP, scripts the database. It gives rows of a direct
/// statement, and a statement run otherwise is refused.
#[test]
fn a_script_is_the_owner_s_and_gives_rows() {
    let db = owned();
    db.create_user("BOB", b"x").unwrap();
    db.create_user("CAROL", b"x").unwrap();
    made(&db, &["GRANT BACKUP TO CAROL"]);
    let refused = db.session("BOB").direct("SCRIPT DATABASE").map(drop).unwrap_err();
    assert_eq!(refused.code, Code::Privilege);
    let Direct::Rows(cursor) = db.session("CAROL").direct("SCRIPT DATABASE").unwrap() else { panic!("rows") };
    let names: Vec<_> = cursor.columns.iter().map(|c| c.name.clone().unwrap()).collect();
    assert_eq!(names, ["PHASE", "OBJECT_KIND", "OBJECT_SCHEMA", "OBJECT_NAME", "STATEMENT"]);
    assert_eq!(db.session(OWNER).run("SCRIPT DATABASE").unwrap_err().code, Code::SyntaxRule);
}

/// Verifies: [EXTENSION] RULES.md D4163, D4166, D4167. Two tables whose
/// foreign keys reference each other, and whose rows do, are remade with
/// their rows, the keys added after the rows. WITH DATA writes an INSERT
/// of each row between the definitions and the keys, and WITH DATA FILES
/// the query of each table's rows.
#[test]
fn tables_that_reference_each_other_are_remade_with_their_rows() {
    let db = owned();
    made(
        &db,
        &[
            "CREATE SCHEMA S",
            "CREATE TABLE S.P (ID INTEGER PRIMARY KEY, C INTEGER)",
            "CREATE TABLE S.C (ID INTEGER PRIMARY KEY, P INTEGER REFERENCES S.P)",
            "ALTER TABLE S.P ADD CONSTRAINT S.P_C FOREIGN KEY (C) REFERENCES S.C",
            "INSERT INTO S.P VALUES (1, NULL)",
            "INSERT INTO S.C VALUES (10, 1)",
            "UPDATE S.P SET C = 10 WHERE ID = 1",
        ],
    );
    let found = script_rows(&db.session(OWNER), "WITH DATA");
    let phase = |kind: &str| found.iter().filter(|r| r[1] == kind).map(|r| r[0].clone()).collect::<Vec<_>>();
    assert_eq!(phase("ROW"), ["2", "2"], "a row each, among the rows");
    let last_row = found.iter().rposition(|r| r[1] == "ROW").unwrap();
    let first_key = found.iter().position(|r| r[4].contains("FOREIGN KEY")).unwrap();
    assert!(first_key > last_row, "the keys after the rows");
    let copy = remade(&db, "WITH DATA");
    same(&db, &copy, &[OWNER]);
    let files = script_rows(&db.session(OWNER), "WITH DATA FILES");
    let queries: Vec<_> = files.iter().filter(|r| r[1] == "ROWS").map(|r| r[4].clone()).collect();
    assert_eq!(queries.len(), 2, "{files:?}");
    assert!(queries.iter().all(|q| q.starts_with("SELECT ID, ")), "{queries:?}");
}
