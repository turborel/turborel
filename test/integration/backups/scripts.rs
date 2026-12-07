//! SCRIPT DATABASE (RULES.md D4160 to D4180). A database's script, run in
//! a new database by its owner, makes a database that holds the same, as
//! the Information Schema and every table's rows show it. Each module
//! makes the objects of one family and checks its round trip.

use turborel::db::{Database, Direct, Session};
use turborel::error::Code;

use crate::common::rows;

mod database;
mod extended;
mod graphs;
mod indexes;
mod round;
mod tables;
mod texts;
mod types;
mod whole;

/// The owner of every database these tests script.
pub const OWNER: &str = "OWNER";

/// The columns that tell when an object was made or changed, which its
/// remade copy was made later, so they are left out of what is compared.
const MADE_AT: [&str; 4] = ["CREATED", "LAST_ALTERED", "CREATED_AT", "LAST_CHANGED"];

/// The tables of the system whose rows tell what the database did or does
/// now, its history and its node's, not what it holds, so they are left
/// out of what is compared.
const HISTORY: [&str; 21] = [
    "ARCHIVED_SEGMENTS",
    "BACKUPS",
    "COLUMN_STATISTICS",
    "CONNECTIONS",
    "FILES",
    "INDEX_STATISTICS",
    "JOBS",
    "LOCKS",
    "MEMORY_RESERVATIONS",
    "REPLICAS",
    "RESTORE_POINTS",
    "RETAINED_HISTORY",
    "SESSIONS",
    "STATEMENT_LATENCY",
    "STATEMENT_LOG",
    "STATEMENT_PLANS",
    "STATEMENT_STATISTICS",
    "TABLE_ACTIVITY",
    "TABLE_STATISTICS",
    "TRANSACTIONS",
    "WAITS",
];

/// A new database, owned by OWNER.
pub fn owned() -> Database {
    let db = Database::new();
    db.create_user(OWNER, b"secret").unwrap();
    db.set_owner(OWNER).unwrap();
    db
}

/// The rows of `SCRIPT DATABASE tail`, run by `s`, each its five columns.
pub fn script_rows(s: &Session, tail: &str) -> Vec<Vec<String>> {
    let sql = format!("SCRIPT DATABASE {tail}");
    let Direct::Rows(mut cursor) = s.direct(&sql).unwrap() else { panic!("{sql} gives rows") };
    let mut out = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        out.push(row.iter().map(ToString::to_string).collect());
    }
    out
}

/// The statements of `SCRIPT DATABASE tail`, run by `s`, in order.
pub fn script(s: &Session, tail: &str) -> Vec<String> {
    script_rows(s, tail).into_iter().map(|mut row| row.pop().unwrap()).collect()
}

/// Runs `statements` in order as OWNER of `db`, each by `Session::direct`.
/// A statement that fails fails the test, named with its error.
pub fn replay(db: &Database, statements: &[String]) {
    let s = db.session(OWNER);
    for sql in statements {
        match s.direct(sql) {
            Ok(Direct::Rows(mut cursor)) => while cursor.fetch().unwrap().is_some() {},
            Ok(Direct::Done(_)) => {}
            Err(e) => panic!("the script's statement failed: {sql}\n{e:?}\nthe script:\n{}", statements.join("\n")),
        }
    }
}

/// A new database made by the script `SCRIPT DATABASE tail` of `db`.
pub fn remade(db: &Database, tail: &str) -> Database {
    let statements = script(&db.session(OWNER), tail);
    let copy = owned();
    replay(&copy, &statements);
    copy
}

/// What `db` holds, as each of `readers` sees it, table by table. These
/// are the rows of each table, of the system's and its own, but those of
/// `HISTORY`, without the columns of `MADE_AT`, sorted, the remarks on
/// tables and columns, and the count of each index's entries.
pub fn held(db: &Database, readers: &[&str]) -> Vec<(String, Vec<String>)> {
    db.maintain().unwrap();
    let mut found = Vec::new();
    for &user in readers {
        let s = db.session(user);
        let tables = rows(&s, "SELECT TABLE_SCHEMA, TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_TYPE <> 'VIEW'").unwrap();
        for table in tables {
            let (schema, name) = table.split_once(',').unwrap();
            if HISTORY.contains(&name) {
                continue;
            }
            let columns = rows(
                &s,
                &format!(
                    "SELECT COLUMN_NAME FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = '{schema}' AND TABLE_NAME = '{name}' \
                     ORDER BY ORDINAL_POSITION"
                ),
            )
            .unwrap();
            let kept: Vec<String> = columns.into_iter().filter(|c| !MADE_AT.contains(&c.as_str())).map(|c| format!("\"{c}\"")).collect();
            if kept.is_empty() {
                continue;
            }
            // A table seen by a privilege other than SELECT is not read.
            let mut read = match rows(&s, &format!("SELECT {} FROM \"{schema}\".\"{name}\"", kept.join(", "))) {
                Ok(read) => read,
                Err(e) => {
                    assert_eq!(e, Code::Privilege, "{schema}.{name}: {e:?}");
                    s.rollback().unwrap();
                    continue;
                }
            };
            read.sort();
            found.push((format!("{user} {schema}.{name}"), read));
        }
        for remarked in [
            "SELECT TABLE_SCHEMA, TABLE_NAME, REMARKS FROM INFORMATION_SCHEMA.TABLES WHERE REMARKS IS NOT NULL",
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, REMARKS FROM INFORMATION_SCHEMA.COLUMNS WHERE REMARKS IS NOT NULL",
        ] {
            let mut remarks = rows(&s, remarked).unwrap();
            remarks.sort();
            found.push((format!("{user} remarks"), remarks));
        }
        let indexes = rows(&s, "SELECT INDEX_NAME FROM INFORMATION_SCHEMA.INDEXES").unwrap();
        let entries = indexes.iter().map(|ix| format!("{ix}: {} entries", db.index_entries(ix.trim()).unwrap())).collect();
        found.push((format!("{user} index entries"), entries));
        s.commit().unwrap();
    }
    found
}

/// Asserts that `a` and `b` hold the same, as each of `readers` sees it,
/// naming the first table that differs.
pub fn same(a: &Database, b: &Database, readers: &[&str]) {
    let (was, is) = (held(a, readers), held(b, readers));
    for ((name, before), (other, after)) in was.iter().zip(&is) {
        assert_eq!(name, other, "the same tables");
        assert_eq!(before, after, "{name} holds the same");
    }
    assert_eq!(was.len(), is.len(), "as many tables");
}
