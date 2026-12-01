//! A LEFT join run in parallel whose right operand gives no row, its rows
//! wider than its keys reach (RULES.md D15, D1076). A subquery of IN whose
//! correlated conjunct can raise is unnested to such a join, and a left row
//! no right row matches takes as many nulls as the right is wide
//! [ISO/IEC 9075:1992 §7.5 GR4, GR5b].

use turborel::db::{Database, Session};
use turborel::error::Code;
use turborel::params::Params;
use turborel::threads::JobPolicy;

use crate::common::{exec, rows};

/// What a session reading in parts sets, so the small tables are read in
/// morsels of a few rows on two threads.
const IN_PARTS: [&str; 3] = ["SET EXECUTOR.MORSEL_ROWS = 4", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0", "SET EXECUTOR.DEGREE = 2"];

/// The queries, each a LEFT join whose right operand gives no row and is
/// wider than its keys reach, every left row unmatched.
const QUERIES: [&str; 4] = [
    // A subquery of IN whose correlated conjunct can raise, unnested to a
    // grouping joined on its keys, the counts it gives judged above.
    "SELECT X.N FROM A X WHERE X.K IN (SELECT S.V FROM A S WHERE S.K = X.N AND S.K / (S.G + 1) = -5) OR X.K <= 14",
    // An empty table, its key the first of its columns.
    "SELECT X.K, D.V FROM A X LEFT JOIN E D ON X.K = D.K",
    // A grouping of the empty table, its key first and its count after.
    "SELECT X.K, D.C FROM A X LEFT JOIN (SELECT K, COUNT(*) AS C FROM E GROUP BY K) D ON X.K = D.K",
    // A filter that can raise and keeps no row, of a table read in parts.
    "SELECT X.K, D.V FROM A X LEFT JOIN (SELECT K, V FROM A WHERE K / (G + 1) = -5) D ON X.K = D.K",
];

/// Schema Q. Table A (K, G, N, V) has 60 rows, G of K mod 5 null every
/// 7th, N from -8 to 8 null every 11th, V a decimal null every 13th, and
/// an index on G. Table E, of the same columns, is empty.
fn database() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION Q
           CREATE TABLE A (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, N INTEGER, V DECIMAL(5,1))
           CREATE TABLE E (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, N INTEGER, V DECIMAL(5,1))",
    )
    .unwrap();
    db.create_index("A_G", "Q.A", &["G"], "btree").unwrap();
    let s = db.session("Q");
    let or_null = |k: i64, period: i64, value: String| if k % period == 0 { "NULL".to_owned() } else { value };
    let values: Vec<String> = (1_i64..=60)
        .map(|k| {
            let g = or_null(k, 7, (k % 5).to_string());
            let n = or_null(k, 11, (k * 13 % 17 - 8).to_string());
            let v = or_null(k, 13, format!("{}.5", k % 9 - 3));
            format!("({k}, {g}, {n}, {v})")
        })
        .collect();
    s.run(&format!("INSERT INTO A VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    db
}

/// The outcome of `sql` in `s`, its rows sorted.
fn outcome(s: &Session, sql: &str) -> Result<Vec<String>, Code> {
    rows(s, sql).map(|mut r| {
        r.sort();
        r
    })
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR4, GR5b] [DESIGN] RULES.md D15,
/// D1076. A LEFT join run in parallel, whose right operand gives no row
/// and whose rows are wider than the columns its keys read, gives each
/// left row with as many nulls as the right is wide, as run alone. That is
/// so of a subquery of IN whose correlated conjunct can raise, unnested to
/// a grouping joined on its keys, of an empty table, of a grouping of one,
/// and of a filter that keeps no row. Regression test (R-TEST-7). The
/// built right operand took its width from its first row, and of none
/// from its keys, so the row above it was short and SQLCODE -910 was
/// raised.
#[test]
fn a_left_join_in_parts_pads_to_its_rights_width() {
    let db = database();
    let (alone, parts) = (db.session("Q"), db.session("Q"));
    for set in IN_PARTS {
        exec(&parts, set).unwrap();
    }
    let plan = parts.explain(QUERIES[0], &Params::new()).unwrap();
    assert!(plan.contains("Parallel") && plan.contains("LeftOuterJoin"), "{plan}");
    for sql in QUERIES {
        let expected = outcome(&alone, sql);
        assert!(expected.as_ref().is_ok_and(|r| !r.is_empty()), "{sql}: {expected:?}");
        assert_eq!(outcome(&parts, sql), expected, "{sql}\n{}", parts.explain(sql, &Params::new()).unwrap());
    }
}
