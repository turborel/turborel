//! \[DESIGN\] (RULES.md D1326) A count of distinct values by a key one
//! value of which most rows hold, run in parallel. The partition of that
//! value is merged and grouped again a sub-part at a time on several
//! threads. Its groups, their order and each set function's value are
//! those the plan run alone, a row at a time, gives.

use turborel::db::{Database, Session};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::alike_runs::three_ways;

/// Rows of the table.
const ROWS: i64 = 8_000;

/// T, of the column store in groups of 2048, its rows in the order of
/// K. G is 0 in nine rows of ten and else one of 40 values, and null in
/// every 97th row; X a value of its own every third row, null in every
/// 13th; N its name; F, K and a tenth.
fn table() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER PRIMARY KEY, G INTEGER, X INTEGER, N VARCHAR(8), F DOUBLE PRECISION)
             USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)",
    )
    .unwrap();
    let a = db.session("A");
    let values: Vec<String> = (0..ROWS)
        .map(|k| {
            let g = if k % 97 == 5 {
                "NULL".to_owned()
            } else if k % 10 == 3 {
                (1 + k.div_euclid(10) % 40).to_string()
            } else {
                "0".to_owned()
            };
            let x = if k % 13 == 4 { "NULL".to_owned() } else { k.div_euclid(3).to_string() };
            format!("({k}, {g}, {x}, 'g{}', {k}.1E0)", k % 7)
        })
        .collect();
    a.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    a.commit().unwrap();
    db.maintain().unwrap();
    (db, a)
}

/// Verifies: [X3.135-1986 §5.22 GR2, §6.5 GR1] [ISO/IEC 9075-2:2023
/// §10.9 GR4] (RULES.md D1326, D1113) a count of distinct values by a
/// key one value of which nine rows in ten hold gives, by batch on one
/// thread and on four threads, the groups, their order and the counts
/// the plan gives a row at a time. It does so alone, beside COUNT(\*) and exact
/// sums, means and extremes, under HAVING, under a sort that asks for
/// its first rows, of a key of two columns, and beside an approximate
/// sum, whose partition is not split.
#[test]
fn counts_of_distinct_values_of_a_skewed_key_are_the_plans() {
    let (_db, a) = table();
    for sql in [
        "SELECT G, COUNT(DISTINCT X) FROM T GROUP BY G",
        "SELECT G, COUNT(DISTINCT X), COUNT(*), SUM(K), AVG(K), MIN(X), MAX(K), COUNT(X) FROM T GROUP BY G",
        "SELECT G, COUNT(DISTINCT X) FROM T GROUP BY G HAVING COUNT(DISTINCT X) > 15",
        "SELECT G, COUNT(DISTINCT X) AS U FROM T GROUP BY G ORDER BY U DESC, G FETCH FIRST 3 ROWS ONLY",
        "SELECT G, N, COUNT(DISTINCT X), SUM(K) FROM T GROUP BY G, N",
        "SELECT G, COUNT(DISTINCT X), SUM(F) FROM T GROUP BY G",
    ] {
        let (alone, by_batch, together) = three_ways(&a, sql);
        assert!(alone.as_ref().is_ok_and(|r| r.len() > 2), "{sql}: {alone:?}");
        assert_eq!(alone, by_batch, "{sql} by batch");
        assert_eq!(alone, together, "{sql} in parallel");
    }
}
