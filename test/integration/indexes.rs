//! \[EXTENSION\] Indexes created on tables that transactions go on reading
//! and writing (`Database::create_index`, RULES.md D27). The index has one
//! entry for every version a reader may read or garbage collection will
//! take back, however the build and the writers interleave.

use std::thread;

use turborel::db::Database;
use turborel::error::Code;
use turborel::params::Params;

use crate::common::{big, count, exec, rows, setup};

/// Has the maintenance pass collect T of `db` with no transaction open, so
/// every version no one reads is collected, with its index entries
/// (RULES.md D920).
fn settle(db: &Database) {
    db.maintain().unwrap();
}

/// Verifies: [EXTENSION] a transaction that wrote the table before its
/// index was created is refused (SQLCODE -911) at its next statement and at
/// its commit, which rolls it back, as the index has no entries for its
/// rows. One that began after maintains the index. Readers and writers of
/// other tables go on.
#[test]
fn earlier_writers_run_again() {
    let db = setup();
    crate::common::serializable(&db);
    let (early, reader, other) = (db.session("APP"), db.session("APP"), db.session("APP"));
    early.run("UPDATE T SET F = 9 WHERE ID = 1").unwrap();
    other.run("INSERT INTO U VALUES (7, 'Z')").unwrap();
    assert_eq!(count(&reader, "SELECT ID FROM T"), 3);
    db.create_index("T_F", "APP.T", &["F"], "btree").unwrap();
    assert_eq!(exec(&early, "DELETE FROM U WHERE ID = 99").map(drop), Err(Code::Conflict), "its next statement, even on U");
    assert_eq!(early.commit().map_err(|e| e.code), Err(Code::Conflict), "its commit");
    assert_eq!(rows(&early, "SELECT F FROM T WHERE ID = 1"), Ok(vec!["1.5E0".into()]), "rolled back");
    early.run("UPDATE T SET F = 9 WHERE ID = 1").unwrap();
    early.commit().unwrap();
    other.commit().unwrap();
    assert_eq!(count(&reader, "SELECT ID FROM T WHERE F = 9"), 0, "the reader goes on, at its snapshot");
    reader.commit().unwrap();
    assert_eq!(count(&reader, "SELECT ID FROM T WHERE F = 9"), 1);
    settle(&db);
    assert_eq!(db.index_entries("T_F").unwrap(), 3, "rows 1 and 2, and row 3 of a null F (D403)");
}

/// Verifies: [EXTENSION] the build counts the versions that garbage
/// collection will take back but no reader can read any more. Such is an
/// old version left behind when the reader that kept it ended on another
/// table.
///
/// Regression test (R-TEST-7). The build counted only versions a reader
/// could read. So collecting the old version took back the entry of the
/// row's newer version, and the index lost the row.
#[test]
fn lingering_old_versions_are_counted() {
    let db = setup();
    let (s, reader) = (db.session("APP"), db.session("APP"));
    rows(&reader, "SELECT CODE FROM U").unwrap();
    s.run("UPDATE T SET NAME = 'NEW' WHERE ID = 1").unwrap();
    // The reader may read row 1's old version. Once it ends no one reads
    // that version, but its end on U does not collect it.
    s.commit().unwrap();
    reader.commit().unwrap();
    db.create_index("T_F", "APP.T", &["F"], "hash").unwrap();
    s.run("UPDATE T SET NAME = 'NEWER' WHERE ID = 2").unwrap();
    // This commit collects row 1's old version.
    s.commit().unwrap();
    settle(&db);
    assert_eq!(db.index_entries("T_F").unwrap(), 2, "rows 1 and 2 each have their entry");
}

/// Verifies: [EXTENSION] an index built while threads update and insert
/// rows of its table, running again what is refused, finds every row by
/// its value. Once old versions are collected it has exactly one entry per
/// row, none missing and none counted twice by the build and a writer.
#[test]
fn an_index_is_built_while_its_table_is_written() {
    let db = big();
    let threads: Vec<_> = (0..4_i64)
        .map(|t| {
            let db = db.clone();
            thread::spawn(move || {
                let s = db.session("APP");
                for n in 0..200_i64 {
                    let sql = if n % 4 == 0 {
                        format!("INSERT INTO T VALUES ({}, 'W', 0, {})", 1000 + t * 1000 + n, n % 9)
                    } else {
                        format!("UPDATE T SET F = {} WHERE ID = {}", (n + t) % 9, 1 + (n * 7 + t) % 60)
                    };
                    while let Err(e) = s.run(&sql).and_then(|_| s.commit()) {
                        assert_eq!(e.code, Code::Conflict, "{sql}");
                        s.rollback().unwrap();
                    }
                }
            })
        })
        .collect();
    db.create_index("T_F", "APP.T", &["F"], "btree").unwrap();
    for t in threads {
        t.join().unwrap();
    }
    settle(&db);
    let s = db.session("APP");
    // Rows of no F, which the index holds entries of too (D403), and a
    // value of F still few enough to probe for.
    let values: Vec<String> = (5000..7000).map(|i: i64| format!("({i}, 'Z', 0, NULL)")).collect();
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    let plan = s.physical_plan("SELECT ID FROM T WHERE F = 3", &Params::new()).unwrap();
    assert!(plan.contains("T_F"), "the index is read: {plan}");
    for f in 0..9 {
        let by_index = count(&s, &format!("SELECT ID FROM T WHERE F = {f}"));
        let by_scan = count(&s, &format!("SELECT ID FROM T WHERE F + 0 = {f}"));
        assert_eq!(by_index, by_scan, "F = {f}");
    }
    assert_eq!(db.index_entries("T_F").unwrap(), count(&s, "SELECT ID FROM T"), "one entry per row");
}

/// Verifies: [EXTENSION] RULES.md D34, `Database::drop_index`. A dropped
/// index is no longer read, and the answers are the same. A reader that
/// planned with it before goes on. Its name may be used again. A drop is
/// refused of an index that does not exist, of one enforcing a UNIQUE
/// constraint [X3.135-1986 §6.4 GR2], and, under no-wait locking, of one
/// whose table a transaction is writing (SQLCODE -911) until it ends.
#[test]
fn indexes_are_dropped() {
    let db = big();
    let s = db.session("APP");
    let query = "SELECT ID FROM T WHERE NAME = 'N7'";
    assert!(s.physical_plan(query, &Params::new()).unwrap().contains("T_NAME"));
    let before = rows(&s, query);
    let reader = db.session("APP");
    let mut cursor = reader.open_cursor("SELECT ID FROM T WHERE NAME = 'N7'").unwrap();
    s.run("UPDATE T SET F = 1 WHERE ID = 1").unwrap();
    assert_eq!(db.drop_index("T_NAME").map_err(|e| e.code), Err(Code::Conflict), "T is being written");
    s.commit().unwrap();
    db.drop_index("T_NAME").unwrap();
    assert!(cursor.fetch().unwrap().is_some(), "the reader goes on");
    drop(cursor);
    assert!(!s.physical_plan(query, &Params::new()).unwrap().contains("T_NAME"));
    assert_eq!(rows(&s, query), before);
    assert_eq!(db.drop_index("T_NAME").map_err(|e| e.code), Err(Code::Api), "no longer exists");
    assert_eq!(db.drop_index("APP.T.UNIQUE0").map_err(|e| e.code), Err(Code::Api), "a UNIQUE constraint's");
    db.create_index("T_NAME", "APP.T", &["NAME"], "hash").unwrap();
    assert_eq!(rows(&s, query), before);
}

/// Verifies: [DESIGN] access path selection; [EXTENSION] indexes; [ISO/IEC
/// 9075:1992 §8.3 SR6] a lower and an upper bound of a B-link index's
/// column are one probe of both, so the keys past the upper are not read.
/// The bounds are a BETWEEN or two comparisons, inclusive or not, and also
/// after an equality of the index's first column. The rows are those of a
/// scan.
#[test]
fn a_range_is_one_probe_of_both_bounds() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION R CREATE TABLE T (G INTEGER NOT NULL, K INTEGER NOT NULL, V INTEGER)").unwrap();
    let s = db.session("R");
    for k in 0..2000 {
        s.run(&format!("INSERT INTO T VALUES ({}, {k}, {k})", k % 2)).unwrap();
    }
    s.commit().unwrap();
    db.create_index("T_K", "R.T", &["K"], "btree").unwrap();
    db.create_index("T_GK", "R.T", &["G", "K"], "btree").unwrap();
    let cases = [
        ("SELECT V FROM T WHERE K BETWEEN 100 AND 104", 5),
        ("SELECT V FROM T WHERE K > 100 AND K < 104", 3),
        ("SELECT V FROM T WHERE K >= 100 AND K < 104", 4),
        ("SELECT V FROM T WHERE 104 >= K AND K > 100", 4),
        ("SELECT V FROM T WHERE G = 1 AND K BETWEEN 100 AND 110", 5),
    ];
    for (sql, n) in cases {
        let plan = s.explain(sql, &Params::new()).unwrap();
        let physical = plan.split("-- physical:").nth(1).unwrap_or_default();
        assert!(physical.contains("IndexScan") && !physical.contains("Filter"), "{sql}: {plan}");
        let found = rows(&s, sql).unwrap();
        assert_eq!(found.len(), n, "{sql}");
        let scanned: Vec<String> = rows(&s, &sql.replace("WHERE", "WHERE V = V AND")).unwrap();
        assert_eq!(found, scanned, "{sql}: the rows of a scan");
    }
}
