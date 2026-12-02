//! What the role MONITOR sees beyond the sessions' statements (RULES.md
//! D2482, D2483), the views of the database's files, jobs and memory, and
//! the plan of any statement, bound as if it held the privileges binding
//! needs and shown with its literals hidden. And EXPLAIN refused as a
//! prepared statement, with a message that says why (D2480).

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::{Database, Direct, Session};
use turborel::error::{Code, SqlState};
use turborel::params::Params;

use crate::backups::open;
use crate::common::{Scratch, exec, rows};

/// A database in `dir`, whose owner is OWNER, with X's table T, of a
/// default, and view W, of literals, and users M, granted the owner's
/// MONITOR, and Y, granted nothing.
fn watched(dir: &std::path::Path) -> Database {
    let db = open(dir, &Arc::new(FixedClock::at(1_000)));
    for user in ["OWNER", "M", "Y"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER, V VARCHAR(10) DEFAULT 'secret') \
         CREATE VIEW W AS SELECT K FROM T WHERE V = 'hidden' AND K > 41",
    )
    .unwrap();
    let owner = db.session("OWNER");
    exec(&owner, "CREATE ROLE MONITOR").unwrap();
    exec(&owner, "GRANT MONITOR TO M").unwrap();
    owner.commit().unwrap();
    db
}

/// The lines of the rows `sql`, a direct statement, gives, or its error.
fn direct_lines(s: &Session, sql: &str) -> Result<Vec<String>, Code> {
    let Direct::Rows(mut cursor) = s.direct(sql).map_err(|e| e.code)? else { panic!("{sql} gives rows") };
    let mut lines = Vec::new();
    while let Some(row) = cursor.fetch().map_err(|e| e.code)? {
        lines.push(row.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
    }
    Ok(lines)
}

/// Verifies: [EXTENSION] RULES.md D2482. A user granted the owner's
/// MONITOR sees the rows of FILES, JOBS and MEMORY_RESERVATIONS; one
/// granted nothing sees none. A monitor's PATH is the file's name, with no
/// directory, while the owner's names the database's directory. MC/DC of
/// the path's directory shown, owner or monitor.
#[test]
fn a_monitor_reads_the_files_jobs_and_memory() {
    let scratch = Scratch::new("monitor-views");
    let dir = scratch.path("db");
    let db = watched(&dir);
    let (m, y) = (db.session("M"), db.session("Y"));
    for view in ["FILES", "JOBS", "MEMORY_RESERVATIONS"] {
        let sql = format!("SELECT COUNT(*) FROM INFORMATION_SCHEMA.{view}");
        assert_ne!(rows(&m, &sql).unwrap(), ["0"], "{view} to a monitor");
        assert_eq!(rows(&y, &sql).unwrap(), ["0"], "{view} to another user");
    }
    let paths = "SELECT TRIM(PATH) FROM INFORMATION_SCHEMA.FILES";
    let under = dir.display().to_string();
    assert!(rows(&m, paths).unwrap().iter().all(|p| !p.contains(&under) && !p.is_empty()), "names alone");
    assert!(rows(&db.session("OWNER"), paths).unwrap().iter().any(|p| p.contains(&under)), "the owner's whole");
}

/// Verifies: [EXTENSION] RULES.md D2483. A monitor lacking SELECT on X.W
/// sees its plan, bound as if it held it, each literal shown as `?`, so
/// neither the view's 'hidden' and 41 nor the default's 'secret' shows,
/// while the tables' names do. The cases of (may monitor, lacks a
/// privilege) are (yes, yes), hidden; (no, yes), refused SQLCODE -104;
/// and (yes, no), the plan as any user holding SELECT sees it.
#[test]
fn a_monitor_explains_without_privileges_and_sees_no_literal() {
    let scratch = Scratch::new("monitor-explain");
    let db = watched(&scratch.path("db"));
    let (m, y) = (db.session("M"), db.session("Y"));
    let query = "EXPLAIN SELECT K FROM X.W WHERE K < 99";
    let plan = direct_lines(&m, query).unwrap().join("\n");
    assert!(plan.contains("Scan X.T"), "{plan}");
    for literal in ["hidden", "41", "99"] {
        assert!(!plan.contains(literal), "{literal} in {plan}");
    }
    let insert = m.explain("INSERT INTO X.T (K) VALUES (7)", &Params::new()).unwrap();
    assert!(!insert.contains("secret") && !insert.contains('7'), "{insert}");
    assert_eq!(direct_lines(&y, query).unwrap_err(), Code::Privilege, "not a monitor");
    let x = db.session("X");
    exec(&x, "GRANT SELECT ON W TO M").unwrap();
    x.commit().unwrap();
    let granted = direct_lines(&m, query).unwrap().join("\n");
    assert!(granted.contains("'hidden'") && granted.contains("99"), "{granted}");
}

/// Verifies: [EXTENSION] RULES.md D2483. EXPLAIN ANALYZE runs its
/// statement, so a monitor lacking the privileges it needs is refused it
/// as any user is.
#[test]
fn a_monitor_is_refused_explain_analyze_without_privileges() {
    let scratch = Scratch::new("monitor-analyze");
    let db = watched(&scratch.path("db"));
    let m = db.session("M");
    assert_eq!(direct_lines(&m, "EXPLAIN ANALYZE SELECT K FROM X.T").unwrap_err(), Code::Privilege);
}

/// Verifies: [EXTENSION] RULES.md D2480. EXPLAIN and EXPLAIN ANALYZE are
/// refused as prepared statements with SQLSTATE 42000 and a message that
/// says EXPLAIN is direct SQL, to be run directly. A table named EXPLAIN is
/// still prepared. Regression test (R-TEST-7). The refusal read as a
/// failure to parse a table's name at its first character.
#[test]
fn a_prepared_explain_is_refused_as_direct_sql() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE EXPLAIN (K INTEGER)").unwrap();
    let x = db.session("X");
    for sql in ["EXPLAIN SELECT K FROM EXPLAIN", "EXPLAIN ANALYZE SELECT K FROM EXPLAIN", "EXPLAIN DELETE FROM EXPLAIN"] {
        let e = x.prepare(sql).unwrap_err();
        assert_eq!((e.code, e.sqlstate()), (Code::SyntaxRule, SqlState::SYNTAX_ERROR_OR_ACCESS_RULE_VIOLATION), "{sql}");
        assert_eq!(e.msg, "EXPLAIN is direct SQL and is not prepared, so run it directly", "{sql}");
    }
    x.prepare("SELECT K FROM EXPLAIN").unwrap();
    x.prepare("SELECT K FROM EXPLAIN AS ANALYZE").unwrap();
}
