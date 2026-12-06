//! Definitions and a load's groups between a checkpoint and the next, which
//! a crash cuts (RULES.md D4040). Each is followed and recovered alike.

use std::sync::Arc;

use turborel::db::Database;
use turborel::log::MemoryLog;
use turborel::params::Load;

use super::{HALTS, crashed_across, followed, primary, ran, read, recovered};
use crate::common::number;

/// The tables of schema APP each case begins with, and their rows.
const BEGUN: [&str; 6] = [
    "CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V CHAR(6))",
    "CREATE INDEX T_V ON T (V)",
    "CREATE TABLE D (K INTEGER NOT NULL, V CHAR(6))",
    "INSERT INTO T VALUES (1, 'one'), (2, 'two')",
    "INSERT INTO D VALUES (10, 'ten'), (11, 'eleven')",
    "UPDATE T SET V = 'uno' WHERE K = 1",
];

/// What each case reads, of every table it may leave.
fn queries(tables: &[&str]) -> Vec<String> {
    tables.iter().map(|t| format!("SELECT * FROM {t} ORDER BY 1, 2")).collect()
}

/// A primary of schema APP as `BEGUN` makes it runs `window` between two
/// checkpoints and `after` past the second, which a crash cuts at each
/// point it may. The files the crash left, opened to follow and opened to
/// serve, read as the primary does each of `tables` and the names of its
/// indexes.
fn alike(window: &[&str], after: &[&str], tables: &[&str]) {
    for halt in HALTS {
        let log = Arc::new(MemoryLog::new());
        let (primary, halting) = primary(&log);
        primary.schema("CREATE SCHEMA AUTHORIZATION APP").unwrap();
        ran(&primary, "APP", &BEGUN);
        let crashed = crashed_across(&primary, &halting, halt, || ran(&primary, "APP", window));
        ran(&primary, "APP", after);
        let mut queries = queries(tables);
        queries.push("SELECT INDEX_NAME FROM INFORMATION_SCHEMA.INDEXES WHERE TABLE_SCHEMA = 'APP' ORDER BY 1".to_owned());
        let want = read(&primary, "APP", &queries);
        assert_eq!(read(&followed(&crashed, &log), "APP", &queries), want, "{halt:?}: followed");
        assert_eq!(read(&recovered(&crashed, &log), "APP", &queries), want, "{halt:?}: recovered");
    }
}

/// Verifies: [DESIGN] RULES.md D4040. A table made between a checkpoint
/// and the next, which a crash cuts, written then and after, is followed
/// and recovered as the primary holds it.
#[test]
fn a_table_made_in_a_checkpoint_a_crash_cuts_is_followed_whole() {
    let window = ["CREATE TABLE U (K INTEGER NOT NULL, V CHAR(6))", "INSERT INTO U VALUES (20, 'twenty')"];
    alike(&window, &["INSERT INTO U VALUES (21, 'more')"], &["T", "D", "U"]);
}

/// Verifies: [DESIGN] RULES.md D4040. A table dropped between the two
/// checkpoints, and another of its name made then, are followed and
/// recovered as the primary holds them.
#[test]
fn a_table_dropped_in_a_checkpoint_a_crash_cuts_is_followed_whole() {
    let window =
        ["DELETE FROM D WHERE K = 10", "DROP TABLE D CASCADE", "CREATE TABLE D (K INTEGER, W CHAR(3))", "INSERT INTO D VALUES (12, 'new')"];
    alike(&window, &["INSERT INTO D VALUES (13, 'end')", "INSERT INTO T VALUES (3, 'three')"], &["T", "D"]);
}

/// Verifies: [DESIGN] RULES.md D4040. A table altered between the two
/// checkpoints, a column added and the table truncated, is followed and
/// recovered as the primary holds it.
#[test]
fn a_table_altered_in_a_checkpoint_a_crash_cuts_is_followed_whole() {
    let window = [
        "ALTER TABLE D ADD COLUMN W INTEGER DEFAULT 7",
        "INSERT INTO D VALUES (12, 'twelve', 8)",
        "TRUNCATE TABLE T",
        "INSERT INTO T VALUES (5, 'five')",
    ];
    alike(&window, &["UPDATE D SET W = 9 WHERE K = 11", "INSERT INTO T VALUES (6, 'six')"], &["T", "D"]);
}

/// Verifies: [DESIGN] RULES.md D4040. An index made and another dropped
/// between the two checkpoints are followed and recovered as the primary
/// holds them, the rows read through the one made.
#[test]
fn indexes_made_and_dropped_in_a_checkpoint_a_crash_cuts_are_followed_whole() {
    let window = ["DROP INDEX T_V", "CREATE INDEX D_V ON D (V)", "INSERT INTO D VALUES (12, 'twelve')"];
    let after = ["INSERT INTO D VALUES (13, 'twelve')", "DELETE FROM D WHERE K = 11"];
    alike(&window, &after, &["T", "D", "D WHERE V = 'twelve'"]);
}

/// Rows `keys` of table G, loaded through `db` as a load writing straight
/// to the column store's segments (RULES.md D1146), committed.
fn loaded(db: &Database, keys: std::ops::Range<i64>) {
    let s = db.session("APP");
    let p = s.prepare("INSERT INTO G (K, V) VALUES (?, ?)").unwrap();
    let given: Vec<Vec<turborel::value::Value>> = keys.map(|k| vec![number(k), number(k % 7)]).collect();
    s.execute_prepared_rows(&p, &given, Load::Going).unwrap();
    s.execute_prepared_rows(&p, &[], Load::Ending).unwrap();
    s.commit().unwrap();
}

/// The table of the column store a load writes its groups to.
const GROUPED: &str = "CREATE TABLE G (K INTEGER NOT NULL, V INTEGER) USING columnstore \
                       WITH (COLUMNSTORE.GROUP_ROWS = 4096, COLUMNSTORE.LOAD = 'GROUPS')";

/// Verifies: [DESIGN] RULES.md D1146, D4040. Groups a load wrote between
/// the two checkpoints, and a table of the column store made then, are
/// followed and recovered as the primary holds them, with a load after.
#[test]
fn groups_loaded_in_a_checkpoint_a_crash_cuts_are_followed_whole() {
    for halt in HALTS {
        let log = Arc::new(MemoryLog::new());
        let (primary, halting) = primary(&log);
        primary.schema("CREATE SCHEMA AUTHORIZATION APP").unwrap();
        ran(&primary, "APP", &[GROUPED]);
        loaded(&primary, 0..4096);
        let crashed = crashed_across(&primary, &halting, halt, || {
            ran(&primary, "APP", &[&GROUPED.replace("TABLE G", "TABLE H")]);
            loaded(&primary, 4096..8192);
            ran(&primary, "APP", &["DELETE FROM G WHERE K = 5", "INSERT INTO H SELECT K + 1, V FROM G WHERE K < 100"]);
        });
        loaded(&primary, 8192..12288);
        let queries = [
            "SELECT COUNT(*), SUM(K), SUM(V) FROM G",
            "SELECT K, V FROM G WHERE K IN (4, 5, 4100, 9000) ORDER BY K",
            "SELECT COUNT(*), SUM(K) FROM H",
        ]
        .map(str::to_owned);
        let want = read(&primary, "APP", &queries);
        assert_eq!(read(&followed(&crashed, &log), "APP", &queries), want, "{halt:?}: followed");
        assert_eq!(read(&recovered(&crashed, &log), "APP", &queries), want, "{halt:?}: recovered");
    }
}
