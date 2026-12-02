//! An IVF index's search of the k nearest read in parts goes in rounds of
//! its lists (RULES.md D1580), and gives the rows the read alone gives,
//! however its filter refuses entries, plain or coded and re-ranking.

use turborel::db::{Database, Direct, Session};

use crate::common::{exec, rows};

/// The rows of the table.
const ROWS: u32 = 4_000;

/// A vector of 8 dimensions of FLOAT32 of row `k`, near one of 16 centres.
fn dense(k: u32) -> String {
    let parts: Vec<String> = (0..8).map(|d| format!("{}", (k % 16) * 10 + (k * 7 + d * 3) % 9)).collect();
    format!("TO_VECTOR('[{}]', 8, 'FLOAT32')", parts.join(","))
}

/// The text `sql`, an EXPLAIN, gives in `s`.
fn explained(s: &Session, sql: &str) -> String {
    let Ok(Direct::Rows(mut c)) = s.direct(sql) else { panic!("{sql} gave no rows") };
    let mut lines = Vec::new();
    while let Ok(Some(r)) = c.fetch() {
        lines.push(r.iter().map(ToString::to_string).collect::<String>());
    }
    drop(s.rollback());
    lines.join("\n")
}

/// The rounds EXPLAIN ANALYZE of `sql` notes in `s`, none if it notes none.
fn rounds(s: &Session, sql: &str) -> Option<u32> {
    let shown = explained(s, &format!("EXPLAIN ANALYZE {sql}"));
    shown.split("rounds=").nth(1).and_then(|n| n.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse().ok())
}

/// Table T of `ROWS` rows, with an IVF index of V probing 4 lists, plain,
/// and of W, the same vectors, coded by SQ8 and re-ranking, both trained.
/// Sessions read it alone and in parts on two threads of morsels of 64
/// rows.
fn made() -> (Database, Session, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VECTOR(8, FLOAT32), W VECTOR(8, FLOAT32), C INTEGER)")
        .unwrap();
    let a = db.session("A");
    for first in (0..ROWS).step_by(500) {
        let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, {}, {}, {})", dense(k), dense(k), k % 3)).collect();
        exec(&a, &format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    a.commit().unwrap();
    exec(&a, "CREATE INDEX TV ON T (V) USING ivf WITH (IVF.METRIC = EUCLIDEAN, IVF.PROBES = 4)").unwrap();
    exec(&a, "CREATE INDEX TW ON T (W) USING ivf WITH (IVF.METRIC = EUCLIDEAN, IVF.PROBES = 4, IVF.QUANTIZER = SQ8, IVF.RERANK = ON)")
        .unwrap();
    a.commit().unwrap();
    db.maintain().unwrap();
    let parts = db.session("A");
    for set in ["SET EXECUTOR.DEGREE = 2", "SET EXECUTOR.MORSEL_ROWS = 64", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        exec(&parts, set).unwrap();
    }
    exec(&a, "SET EXECUTOR.DEGREE = 1").unwrap();
    (db, a, parts)
}

/// Verifies: [DESIGN] RULES.md D1580, D1579. The k nearest through an IVF
/// index read in parts, plain and coded re-ranking, of a filter asked of
/// each candidate that refuses none, two rows in three, 49 in 50 and all,
/// and asked more rows than qualify, give the rows read alone in order.
/// EXPLAIN shows the read cut by lists in rounds, and EXPLAIN ANALYZE one
/// round unfiltered and more once its filter refuses most, as the serial
/// search widens past its lists. A search within a distance is cut by
/// lists in no rounds. The filtered read was read alone, as each part
/// declined (R-TEST-7).
#[test]
fn the_k_nearest_in_rounds_are_the_read_alone() {
    let (_db, alone, parts) = made();
    let near = dense(1_234);
    for column in ["V", "W"] {
        for (filter, first) in [("", 5), ("WHERE C = 1", 7), ("WHERE MOD(K, 50) = 0", 7), ("WHERE K < 0", 3), ("WHERE K < 3", 7)] {
            let sql = format!(
                "SELECT K FROM T {filter} ORDER BY VECTOR_DISTANCE({column}, {near}, 'EUCLIDEAN') FETCH APPROX FIRST {first} ROWS ONLY \
                 HINT (VECTOR_INFILTER)"
            );
            assert_eq!(rows(&parts, &sql), rows(&alone, &sql), "{sql}");
            let shown = explained(&parts, &format!("EXPLAIN {sql}"));
            assert!(shown.contains(&format!("cut by lists of T{column} in rounds")), "{sql}:\n{shown}");
        }
        let plain = format!("SELECT K FROM T ORDER BY VECTOR_DISTANCE({column}, {near}, 'EUCLIDEAN') FETCH APPROX FIRST 5 ROWS ONLY");
        assert_eq!(rounds(&parts, &plain), Some(1), "{plain}");
        let most = plain.replace("FROM T ORDER", "FROM T WHERE MOD(K, 50) = 0 ORDER") + " HINT (VECTOR_INFILTER)";
        assert!(rounds(&parts, &most).is_some_and(|n| n > 1), "{most}");
    }
    let within = format!(
        "SELECT K FROM T WHERE VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN') < 12 ORDER BY VECTOR_DISTANCE(V, {near}, 'EUCLIDEAN') \
         FETCH APPROX FIRST 50 ROWS ONLY"
    );
    assert_eq!(rows(&parts, &within), rows(&alone, &within));
    let shown = explained(&parts, &format!("EXPLAIN {within}"));
    assert!(shown.contains("cut by lists of TV") && !shown.contains("in rounds"), "{shown}");
}
