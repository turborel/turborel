//! Rows a LEFT join run in parallel pads with nulls, read above by a mark
//! join, a semi join or an antijoin of a subquery correlated by the padded
//! columns (RULES.md D15, D643, D1075, D1076). The padded rows have the
//! columns their layout says, though the right operand gives no row, and
//! a null they hold matches no row [ISO/IEC 9075:1992 §7.5 GR5b, §8.4].

use turborel::db::{Database, Session};
use turborel::error::Code;
use turborel::params::Params;
use turborel::threads::JobPolicy;

use crate::common::{exec, rows};

/// What a session reading in parts sets, so the small tables are read in
/// morsels of a few rows on two threads.
const IN_PARTS: [&str; 3] = ["SET EXECUTOR.MORSEL_ROWS = 4", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0", "SET EXECUTOR.DEGREE = 2"];

/// The queries, each over A LEFT JOIN C, its right empty where Y.N > 9,
/// as no N passes 8, and not empty where Y.N > 0.
const QUERIES: [&str; 8] = [
    // A NOT IN correlated by a padded column, a mark join over the join.
    "SELECT Y.G FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE ((Y.V NOT BETWEEN 13 AND 2 AND X.S LIKE '%B%') OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4)))",
    "SELECT X.K, Y.N FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE X.S LIKE '%B%' OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N))",
    // The same, the right holding rows.
    "SELECT X.K, Y.N FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 0 WHERE X.S LIKE '%B%' OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N))",
    // An IN, a semi join or a mark join.
    "SELECT X.K, Y.N FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE X.K <= 30 OR X.K IN (SELECT S.K FROM C S WHERE S.N = Y.N)",
    // NOT EXISTS and EXISTS, an antijoin and a semi join.
    "SELECT X.K, Y.N FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE NOT EXISTS (SELECT 1 FROM C S WHERE S.N = Y.N)",
    "SELECT X.K, Y.N FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 0 WHERE EXISTS (SELECT 1 FROM C S WHERE S.N = Y.N)",
    // A NOT IN of a subquery that gives nulls, uncorrelated.
    "SELECT X.K, Y.N FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE X.S LIKE '%B%' OR NOT (X.N IN (SELECT S.N FROM C S))",
    // Every column of the padded rows.
    "SELECT X.K, X.G, X.N, X.S, X.V, Y.K, Y.G, Y.N, Y.S, Y.V FROM A X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9",
];

/// Schema Q. Tables A, of 60 rows, and C, of 8, each (K, G, N, S, V), the
/// values of row k moving by a step of 1 in A and 3 in C, G of 0 to 4, N
/// of -8 to 8, S one of six strings and V a decimal, each null at a period
/// of its own, and an index on A's G.
fn database() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION Q
           CREATE TABLE A (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, N INTEGER, S CHAR(4), V DECIMAL(5,1))
           CREATE TABLE C (K INTEGER NOT NULL, G INTEGER, N INTEGER, S CHAR(4), V DECIMAL(5,1))",
    )
    .unwrap();
    db.create_index("A_G", "Q.A", &["G"], "btree").unwrap();
    let s = db.session("Q");
    for (table, count, step) in [("A", 60_i64, 1_i64), ("C", 8, 3)] {
        let values: Vec<String> = (1..=count).map(|k| row(k, step)).collect();
        s.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    db
}

/// Row `k` of a table whose values move by `step`.
fn row(k: i64, step: i64) -> String {
    let or_null = |period: i64, value: String| if k % period == 0 { "NULL".to_owned() } else { value };
    let strings = ["A", "AB", "BA", "B", "ABC", "BAB"];
    let s = strings.get(usize::try_from(k * step % 6).unwrap()).unwrap();
    let g = or_null(7, (k * step % 5).to_string());
    let n = or_null(11, (k * 13 * step % 17 - 8).to_string());
    let v = or_null(13, format!("{}.5", k * step % 9 - 3));
    format!("({k}, {g}, {n}, {}, {v})", or_null(9, format!("'{s}'")))
}

/// The outcome of `sql` in `s`, its rows sorted.
fn outcome(s: &Session, sql: &str) -> Result<Vec<String>, Code> {
    rows(s, sql).map(|mut r| {
        r.sort();
        r
    })
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR5b, §8.4] [DESIGN] RULES.md D15,
/// D643, D1075, D1076. Run in parallel, by batches and row by row, a LEFT
/// join whose right operand gives no row, or some, read above by a mark
/// join of a NOT IN or an IN correlated by its padded columns, by an
/// antijoin of a NOT EXISTS, a semi join of an EXISTS, or a NOT IN of a
/// subquery giving nulls, gives the rows it gives run alone. Regression
/// test (R-TEST-7). The built right operand of no row held no vectors, so
/// the rows of nulls a batch gave lacked the right's columns, the mark
/// added after them was read in another column's place, and the NOT IN
/// lost every row.
#[test]
fn rows_a_left_join_pads_in_parts_are_read_as_alone() {
    let db = database();
    let (alone, parts) = (db.session("Q"), db.session("Q"));
    for set in IN_PARTS {
        exec(&parts, set).unwrap();
    }
    for batches in ["ON", "OFF"] {
        for s in [&alone, &parts] {
            exec(s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        }
        let plan = parts.explain(QUERIES[0], &Params::new()).unwrap();
        assert!(plan.contains("Parallel") && plan.contains("LeftOuterJoin"), "{plan}");
        for sql in QUERIES {
            let expected = outcome(&alone, sql);
            assert!(expected.as_ref().is_ok_and(|r| !r.is_empty()), "{sql}: {expected:?}");
            assert_eq!(outcome(&parts, sql), expected, "BATCHES {batches}: {sql}\n{}", parts.explain(sql, &Params::new()).unwrap());
        }
    }
}
