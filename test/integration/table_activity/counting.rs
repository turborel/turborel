//! What each table's counts count: its scans and the rows they read, apart
//! from its indexes' searches, and the rows inserted, updated and deleted,
//! undone or not.

use turborel::params::Params;
use turborel::value::{Decimal, Value};

use super::{NOW, counts, owned, since};
use crate::common::{exec, rows};

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §21.1]; RULES.md D2680,
/// D2681. Two reads of the counts a second apart show what was done to
/// each table in that second, and nothing of one table shows in the
/// other's. T is scanned twice, by a query and by an UPDATE's search,
/// 1,000 rows each, and 10 rows updated. U is scanned once by a DELETE's
/// search, its 12 rows read, 2 rows inserted and 1 deleted. The
/// conditions are of expressions no scan is told, so each reads every row.
#[test]
fn two_reads_a_second_apart_show_that_seconds_work_per_table() {
    let (db, clock) = owned();
    let (t, u) = (counts(&db, "T"), counts(&db, "U"));
    let x = db.session("X");
    x.run("INSERT INTO U VALUES (11), (12)").unwrap();
    x.run("UPDATE T SET V = 'w' WHERE CHAR_LENGTH(V) = 2").unwrap();
    x.run("DELETE FROM U WHERE K + 0 = 1").unwrap();
    assert_eq!(rows(&x, "SELECT COUNT(*) FROM T WHERE CHAR_LENGTH(V) = 4").unwrap(), ["900"]);
    x.commit().unwrap();
    clock.set(NOW + 1_000_000);
    assert_eq!(since(t, counts(&db, "T")), [2, 2000, 0, 10, 0], "T in that second");
    assert_eq!(since(u, counts(&db, "U")), [1, 12, 2, 0, 1], "U in that second");
}

/// Verifies: [EXTENSION] RULES.md D2680, D2681. An update-only workload
/// shows in ROWS_UPDATED alone, though the table's ROW_COUNT does not
/// move. Each UPDATE finds its row by the index, so no scan of the table
/// is counted, and the index's searches are.
#[test]
fn an_update_only_workload_shows_in_rows_updated() {
    let (db, _clock) = owned();
    let before = counts(&db, "T");
    let x = db.session("X");
    for k in [3, 30, 300, 301, 302] {
        x.run(&format!("UPDATE T SET V = 'u' WHERE K = {k}")).unwrap();
    }
    x.commit().unwrap();
    assert_eq!(since(before, counts(&db, "T")), [0, 0, 0, 5, 0]);
    let held = "SELECT ROW_COUNT FROM INFORMATION_SCHEMA.TABLE_STATISTICS WHERE TABLE_NAME = 'T'";
    assert_eq!(rows(&db.session("OWNER"), held).unwrap(), ["1000"], "its rows held unchanged");
}

/// Verifies: [EXTENSION] RULES.md D2681. The counts are of work done. The
/// rows of a transaction rolled back stay counted, and so do those a
/// statement wrote before it failed, which it undid. A duplicate key
/// fails the third row of an INSERT once the row is stored, so all three
/// are counted.
#[test]
fn writes_undone_stay_counted() {
    let (db, _clock) = owned();
    let x = db.session("X");
    x.run("CREATE TABLE P (K INTEGER PRIMARY KEY)").unwrap();
    x.run("INSERT INTO P VALUES (1)").unwrap();
    x.commit().unwrap();
    let before = counts(&db, "P");
    x.run("INSERT INTO P VALUES (2), (3)").unwrap();
    x.run("DELETE FROM P WHERE K = 1").unwrap();
    x.rollback().unwrap();
    assert_eq!(since(before, counts(&db, "P")), [0, 0, 2, 0, 1], "rolled back");
    let failed = x.run("INSERT INTO P VALUES (4), (5), (1)");
    assert!(failed.is_err(), "a duplicate key");
    x.commit().unwrap();
    assert_eq!(since(before, counts(&db, "P")), [0, 0, 5, 0, 1], "the failed statement's rows too");
    assert_eq!(rows(&x, "SELECT K FROM P").unwrap(), ["1"], "all of it undone");
}

/// Verifies: [EXTENSION] RULES.md D2680. A row found by an index search
/// is counted as the index's search, not as a scan of the table, and a
/// scan of the whole table is one scan of all its rows. A COUNT(*) the
/// table's storage answers is a scan of it, of no row read, as a
/// session's ROWS_READ counts none.
#[test]
fn an_index_search_is_no_scan_of_its_table() {
    let (db, _clock) = owned();
    let x = db.session("X");
    let before = counts(&db, "T");
    assert_eq!(rows(&x, "SELECT V FROM T WHERE K = 5").unwrap(), ["v5"]);
    assert_eq!(since(before, counts(&db, "T")), [0, 0, 0, 0, 0], "an index search");
    assert_eq!(rows(&x, "SELECT MAX(V) FROM T").unwrap(), ["v999"]);
    assert_eq!(since(before, counts(&db, "T")), [1, 1000, 0, 0, 0], "a scan of every row");
    assert_eq!(rows(&x, "SELECT COUNT(*) FROM T").unwrap(), ["1000"]);
    assert_eq!(since(before, counts(&db, "T")), [2, 1000, 0, 0, 0], "counted by its storage");
}

/// Verifies: [EXTENSION] RULES.md D2681. A scan split into morsels read
/// by four workers at once is one scan, of every row once, each morsel's
/// rows added by the thread that read them.
#[test]
fn a_parallel_scan_counts_once_with_every_row() {
    let (db, _clock) = owned();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    let x = db.session("X");
    for set in ["SET EXECUTOR.DEGREE = 4", "SET EXECUTOR.MORSEL_ROWS = 64", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        exec(&x, set).unwrap();
    }
    let sql = "SELECT SUM(K) FROM T WHERE CHAR_LENGTH(V) = 4";
    assert!(x.physical_plan(sql, &Params::new()).unwrap().contains("Parallel"), "split into morsels");
    let before = counts(&db, "T");
    assert_eq!(rows(&x, sql).unwrap(), [(100..1000).sum::<i64>().to_string()]);
    assert_eq!(since(before, counts(&db, "T")), [1, 1000, 0, 0, 0]);
}
