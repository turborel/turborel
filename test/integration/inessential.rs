//! Conjuncts whose result is not needed go unevaluated (RULES.md D15). A
//! conjunct that can raise an error is inessential on a row an index, a
//! pruned partition or a skipped block never reads, or another conjunct is
//! false of [ISO/IEC 9075:1992 §3.3.4.4]. So a selective index is read
//! though another conjunct can raise, and that conjunct raises of every
//! row the statement returns or changes.

mod padded;
mod raising_reads;
mod widths;

use turborel::db::{Database, Session};
use turborel::params::Params;

use crate::common::{exec, failure, fetched, rows, sorted};

/// Rows in each table of `tables`.
const ROWS: i32 = 300;

/// The SQLSTATE of a division by zero.
const DIVIDED_BY_ZERO: &str = "22012";

/// The value of G of row `k` of `tables`, its key mod 10, never 4.
fn group(k: i32) -> i32 {
    if k % 10 == 4 { 3 } else { k % 10 }
}

/// Schema N holds T (K, G), indexed on G; U of every K of T; P, T's rows
/// partitioned by RANGE of G, of an empty partition P4 of G 4; C, T's rows
/// in the column store; and V, a view of T. No row has G 4.
fn tables() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION N").unwrap();
    let s = db.session("N");
    for sql in [
        "CREATE TABLE T (K INTEGER NOT NULL, G INTEGER NOT NULL)",
        "CREATE TABLE U (K INTEGER NOT NULL)",
        "CREATE TABLE P (K INTEGER NOT NULL, G INTEGER NOT NULL) PARTITION BY RANGE (G)",
        "CREATE TABLE P0 PARTITION OF P FOR VALUES FROM (0) TO (4)",
        "CREATE TABLE P4 PARTITION OF P FOR VALUES FROM (4) TO (5)",
        "CREATE TABLE P5 PARTITION OF P FOR VALUES FROM (5) TO (100)",
        "CREATE TABLE C (K INTEGER NOT NULL, G INTEGER NOT NULL) USING columnstore",
        "CREATE VIEW V AS SELECT K, G FROM T",
    ] {
        exec(&s, sql).unwrap();
    }
    let values: Vec<String> = (0..ROWS).map(|k| format!("({k}, {})", group(k))).collect();
    for table in ["T", "P", "C"] {
        s.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
    }
    let keys: Vec<String> = (0..ROWS).map(|k| format!("({k})")).collect();
    s.run(&format!("INSERT INTO U VALUES {}", keys.join(", "))).unwrap();
    s.commit().unwrap();
    db.create_index("T_G", "N.T", &["G"], "btree").unwrap();
    db.maintain().unwrap();
    (db, s)
}

/// The physical plan of `sql`, as EXPLAIN shows it.
fn plan(s: &Session, sql: &str) -> String {
    let shown = s.explain(sql, &Params::new()).unwrap();
    shown.split("-- physical:").nth(1).unwrap_or_default().to_owned()
}

/// Adds a row of G 4, key 1000, to T, P and C.
fn add_a_fourth(s: &Session) {
    for table in ["T", "P", "C"] {
        s.run(&format!("INSERT INTO {table} VALUES (1000, 4)")).unwrap();
    }
    s.run("INSERT INTO U VALUES (1000)").unwrap();
    s.commit().unwrap();
}

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4, §8.12 GR1]; [DESIGN] RULES.md
/// D15, D34. `G = 4 AND MOD(K, 0) = 0`, of no row of G 4, gives no rows
/// through the index on G, which EXPLAIN shows, as MOD is inessential of
/// every row the index leaves out. Once a row of G 4 is there, it raises
/// the division by zero, SQLSTATE 22012, by batches and row by row.
#[test]
fn an_index_is_read_though_another_conjunct_can_raise() {
    let (_db, s) = tables();
    let sql = "SELECT K FROM T WHERE G = 4 AND MOD(K, 0) = 0";
    assert!(plan(&s, sql).contains("using T_G"), "{}", plan(&s, sql));
    assert_eq!(rows(&s, sql), Ok(Vec::new()));
    add_a_fourth(&s);
    for batches in ["ON", "OFF"] {
        exec(&s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        assert_eq!(failure(fetched(&s, sql)).1, DIVIDED_BY_ZERO, "by batches {batches}");
    }
}

/// The queries of `G = 4 AND MOD(..., 0) = 0` of ON, HAVING, a view, a
/// partitioned table and a column table.
const PLACES: [&str; 5] = [
    "SELECT T.K FROM T JOIN U ON T.K = U.K AND T.G = 4 AND MOD(T.K, 0) = 0",
    "SELECT G, COUNT(*) FROM T GROUP BY G HAVING G = 4 AND MOD(COUNT(*), 0) = 0",
    "SELECT K FROM V WHERE G = 4 AND MOD(K, 0) = 0",
    "SELECT K FROM P WHERE G = 4 AND MOD(K, 0) = 0",
    "SELECT K FROM C WHERE G = 4 AND MOD(K, 0) = 0",
];

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4, §7.5 GR1c, §7.8 GR1]; [DESIGN]
/// RULES.md D15. Of ON, HAVING, a view, a partitioned table whose pruning
/// reads the empty partition alone and a column table that skips its
/// blocks, `G = 4 AND MOD(..., 0) = 0` gives no rows while no row has G
/// 4, and raises 22012 of a row or group of G 4 the statement would give.
#[test]
fn every_place_leaves_out_rows_of_an_inessential_conjunct() {
    let (_db, s) = tables();
    for sql in PLACES {
        assert_eq!(rows(&s, sql), Ok(Vec::new()), "{sql}");
    }
    add_a_fourth(&s);
    for sql in PLACES {
        assert_eq!(failure(fetched(&s, sql)).1, DIVIDED_BY_ZERO, "{sql}");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4, §13.9 GR1, §13.7 GR1]; [DESIGN]
/// RULES.md D15. An UPDATE and a DELETE of `G = 4 AND MOD(K, 0) = 0`
/// change no row while none has G 4, and raise 22012 of a row they would
/// change, which then stays as it was.
#[test]
fn changes_raise_of_the_rows_they_change() {
    let (_db, s) = tables();
    let changes = ["UPDATE T SET K = K + 1 WHERE G = 4 AND MOD(K, 0) = 0", "DELETE FROM T WHERE G = 4 AND MOD(K, 0) = 0"];
    for sql in changes {
        s.run(sql).unwrap();
    }
    assert_eq!(sorted(&s, "SELECT COUNT(*) FROM T"), [ROWS.to_string()]);
    add_a_fourth(&s);
    for sql in changes {
        assert_eq!(failure(s.run(sql)).1, DIVIDED_BY_ZERO, "{sql}");
    }
    assert_eq!(sorted(&s, "SELECT K FROM T WHERE G = 4"), ["1000"]);
}

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4]; [DESIGN] RULES.md D15, D34.
/// Of generated rows none of which raises, conjuncts that can raise beside
/// those an index, a partition or the column store reads by give the rows
/// of a full scan of the same rows, by batches and row by row.
#[test]
fn results_are_a_full_scans() {
    let (_db, s) = tables();
    exec(&s, "CREATE TABLE S (K INTEGER NOT NULL, G INTEGER NOT NULL)").unwrap();
    s.run("INSERT INTO S SELECT K, G FROM T").unwrap();
    s.commit().unwrap();
    let conditions = [
        "G = 3 AND 100 / (K + 1000) >= 0",
        "G < 3 AND MOD(K, G + 1) = 0",
        "G IN (1, 7) AND 10 / (G + 1) >= 1 AND K < 200",
        "G = 9 AND CAST(K AS SMALLINT) > 100",
        "G BETWEEN 2 AND 5 AND K / (G + 1) > 20",
    ];
    for cond in conditions {
        let full = sorted(&s, &format!("SELECT K, G FROM S WHERE {cond}"));
        assert!(!full.is_empty(), "{cond}");
        for table in ["T", "P", "C", "V"] {
            let sql = format!("SELECT K, G FROM {table} WHERE {cond}");
            let (batched, by_rows) = crate::common::both_ways(&s, &sql);
            assert_eq!((&batched, &by_rows), (&full, &full), "{sql}");
        }
        let joined = format!("SELECT T.K, T.G FROM T JOIN U ON T.K = U.K AND {}", cond.replace('K', "T.K").replace('G', "T.G"));
        assert_eq!(sorted(&s, &joined), full, "{joined}");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4]; [DESIGN] RULES.md D15, D354.
/// A conjunct that can raise is ranked among the others, so one cheaper
/// and false of every row is judged first, read by batches, and the
/// division by zero written first is inessential of every row.
#[test]
fn cheaper_conjuncts_are_judged_first() {
    let (_db, s) = tables();
    let sql = "SELECT K FROM U WHERE MOD(K, 0) = 0 AND NOT (K <> 5000)";
    assert_eq!(rows(&s, sql), Ok(Vec::new()), "{}", plan(&s, sql));
}

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4, §8.8 GR1]; [DESIGN] RULES.md
/// D15, D541. EXISTS of a subquery whose correlated conjuncts can raise is
/// a semi join, and NOT EXISTS an antijoin, their raising conjunct judged
/// of the pairs the correlation matches. Of no row of G 4 they keep no
/// row and every row, and once a row of G 4 matches, they raise 22012.
#[test]
fn existence_of_a_raising_subquery_is_a_semi_join() {
    let (_db, s) = tables();
    let exists = "SELECT K FROM U WHERE EXISTS (SELECT 1 FROM T WHERE T.K = U.K AND MOD(T.K + U.K, 0) = 0 AND T.G = 4)";
    let none = "SELECT K FROM U WHERE NOT EXISTS (SELECT 1 FROM T WHERE T.K = U.K AND MOD(T.K + U.K, 0) = 0 AND T.G = 4)";
    for (sql, method) in [(exists, "Semi"), (none, "Anti")] {
        assert!(plan(&s, sql).contains(method), "{}", plan(&s, sql));
    }
    assert_eq!(rows(&s, exists), Ok(Vec::new()));
    assert_eq!(sorted(&s, &format!("SELECT COUNT(*) FROM ({none}) AS N")), [ROWS.to_string()]);
    add_a_fourth(&s);
    for sql in [exists, none] {
        assert_eq!(failure(fetched(&s, sql)).1, DIVIDED_BY_ZERO, "{sql}");
    }
}
