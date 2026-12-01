//! \[DESIGN\] Lateral derived tables as steps of a part cut by their
//! outer rows (RULES.md D1605). A lateral query planned once with slots
//! runs for each outer row on the part's threads, and the statement gives
//! the rows, in the order, and the error the plan run alone gives. Of
//! an index's probe per row, a nearest read per row, a batch of query
//! vectors, a LEFT lateral with outer nulls, a limit over it and a query
//! that fails for some rows. A query that invokes a routine stays on the
//! statement's thread.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{failed, rows};

/// The outer rows.
const OUTER: u32 = 600;

/// A session of user A over O (K, G, Q), the outer rows, G null of every
/// fiftieth, Q a vector; I (G, R), keyed by both, 40 rows of each G; and
/// V (K, W), vectors under an IVF index; run on `degree` threads.
fn tables(degree: u32) -> Session {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE O (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, Q VECTOR(4, FLOAT32))
           CREATE TABLE I (G INTEGER NOT NULL, R INTEGER NOT NULL, PRIMARY KEY (G, R))
           CREATE TABLE V (K INTEGER NOT NULL PRIMARY KEY, W VECTOR(4, FLOAT32))",
    )
    .unwrap();
    let s = db.session("A");
    let outer: Vec<String> = (0..OUTER)
        .map(|k| {
            let g = if k % 50 == 7 { "NULL".to_owned() } else { (k % 30).to_string() };
            format!("({k}, {g}, {})", vector(k))
        })
        .collect();
    s.run(&format!("INSERT INTO O VALUES {}", outer.join(", "))).unwrap();
    let inner: Vec<String> = (0..30).flat_map(|g| (0..40).map(move |r| format!("({g}, {r})"))).collect();
    s.run(&format!("INSERT INTO I VALUES {}", inner.join(", "))).unwrap();
    for first in (0..700).step_by(100) {
        let values: Vec<String> = (first..first + 100).map(|k| format!("({k}, {})", vector(k * 3))).collect();
        s.run(&format!("INSERT INTO V VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    s.run("CREATE INDEX V_W ON V (W) USING ivf WITH (IVF.METRIC = EUCLIDEAN)").unwrap();
    s.commit().unwrap();
    for set in ["SET EXECUTOR.MORSEL_ROWS = 64", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        s.run(set).unwrap();
    }
    s.run(&format!("SET EXECUTOR.DEGREE = {degree}")).unwrap();
    s
}

/// A vector of 4 dimensions made of `k`.
fn vector(k: u32) -> String {
    format!("TO_VECTOR('[{},{},{},{}]', 4, 'FLOAT32')", k % 7, k % 11, k % 13, k % 17)
}

/// The rows of `sql` alone and on four threads, after EXPLAIN on four
/// threads shows `cut`, or shows no lateral cut if `cut` is empty.
fn both(sql: &str, cut: bool) -> (Vec<String>, Vec<String>) {
    let (alone, parted) = (tables(1), tables(4));
    let shown = parted.physical_plan(sql, &Params::new()).unwrap();
    assert_eq!(shown.contains("cut by outer rows"), cut, "{sql}:\n{shown}");
    (rows(&alone, sql).unwrap(), rows(&parted, sql).unwrap())
}

/// Verifies: [DESIGN] RULES.md D1605. A lateral query probing an index for
/// each outer row, its first rows by an ORDER BY, gives on four threads
/// the rows it gives alone, in their order, and EXPLAIN names its part
/// cut by outer rows. Regression test (R-TEST-7): such a lateral was run
/// on the statement's thread alone.
#[test]
fn a_lateral_probe_per_row_gives_the_rows_it_gives_alone() {
    let sql = "SELECT O.K, T.R FROM O, LATERAL (SELECT R FROM I WHERE I.G = O.G ORDER BY R DESC FETCH FIRST 3 ROWS ONLY) AS T";
    let (alone, parted) = both(sql, true);
    assert_eq!(alone.len(), 3 * 588, "three rows of each outer row with a G");
    assert_eq!(parted, alone);
    let shown = tables(4).physical_plan(sql, &Params::new()).unwrap();
    assert!(shown.contains("cut by outer rows, rows of null keys run here"), "{shown}");
}

/// Verifies: [DESIGN] RULES.md D1605. A lateral query of set functions,
/// grouped and not, gives on four threads the rows it gives alone, its
/// groups of a null outer value as the plan alone gives them. The groups
/// of a row are in no order the query defines, so those are compared
/// sorted.
#[test]
fn a_lateral_grouping_per_row_gives_the_rows_it_gives_alone() {
    for sql in [
        "SELECT O.K, T.N, T.M FROM O, LATERAL (SELECT COUNT(*), MAX(R) FROM I WHERE I.G = O.G AND R < MOD(O.K, 40)) AS T (N, M)",
        "SELECT O.K, T.B, T.S FROM O, LATERAL (SELECT R, SUM(G) FROM I WHERE I.G = O.G AND R < 4 GROUP BY R) AS T (B, S)",
    ] {
        let (mut alone, mut parted) = both(sql, true);
        let expected = if sql.contains("GROUP BY") { 4 * 588 } else { 600 };
        assert_eq!(alone.len(), expected, "{sql}");
        assert!(sql.contains("GROUP BY") || alone.contains(&"7,0,NULL".to_owned()), "a null outer value's group");
        if sql.contains("GROUP BY") {
            alone.sort();
            parted.sort();
        }
        assert_eq!(parted, alone, "{sql}");
    }
}

/// Verifies: [DESIGN] RULES.md D1605. A lateral query whose outer value is
/// placed in no index's probe evaluates a null outer value on the part's
/// threads as the null it is, and EXPLAIN says no row runs elsewhere.
#[test]
fn a_lateral_of_no_probe_runs_null_outer_values_in_its_part() {
    let sql = "SELECT O.K, T.R FROM O, LATERAL (SELECT R FROM I WHERE I.R = O.G OR (O.G IS NULL AND I.R = 3)) AS T";
    let (alone, parted) = both(sql, true);
    assert_eq!(alone.iter().filter(|r| *r == "7,3").count(), 30, "a null outer value's rows");
    assert_eq!(parted, alone);
    let shown = tables(4).physical_plan(sql, &Params::new()).unwrap();
    assert!(!shown.contains("null keys"), "{shown}");
}

/// Verifies: [DESIGN] RULES.md D1605, D1579. A nearest read through an
/// IVF index for each outer row's vector gives on four threads the rows
/// it gives alone, in order, each search run whole for its row.
#[test]
fn a_lateral_nearest_read_per_row_gives_the_rows_it_gives_alone() {
    let sql = "SELECT O.K, T.K FROM O, LATERAL (SELECT V.K FROM V \
               ORDER BY L2_DISTANCE(V.W, O.Q) FETCH APPROX FIRST 2 ROWS ONLY) AS T";
    let (alone, parted) = both(sql, true);
    assert_eq!(alone.len(), 2 * 600);
    assert_eq!(parted, alone);
}

/// Verifies: [DESIGN] RULES.md D1605. A batch of query vectors, a VALUES
/// list joined laterally, is cut by its rows and gives the rows it gives
/// alone.
#[test]
fn a_batch_of_query_vectors_is_cut_by_its_rows() {
    let batch: Vec<String> = (0..200).map(|k| format!("({k}, {})", vector(k * 5))).collect();
    let sql = format!(
        "SELECT B.N, T.K FROM (VALUES {}) AS B (N, Q), LATERAL (SELECT V.K FROM V \
         ORDER BY L2_DISTANCE(V.W, B.Q), V.K FETCH FIRST 3 ROWS ONLY) AS T",
        batch.join(", ")
    );
    let (alone, parted) = both(&sql, true);
    assert_eq!(alone.len(), 600);
    assert_eq!(parted, alone);
}

/// Verifies: [DESIGN] RULES.md D1605; [ISO/IEC 9075-2:2023 §7.10 GR1d]. A
/// LEFT lateral keeps an outer row its query gives no row of, and one
/// whose outer value is null, its columns null, which runs as the plan
/// alone runs it; and a limit over the lateral gives the first rows the
/// plan alone gives.
#[test]
fn a_left_lateral_and_a_limit_over_one_give_the_rows_alone() {
    let left = "SELECT O.K, T.R FROM O LEFT JOIN LATERAL (SELECT R FROM I WHERE I.G = O.G AND R > 37 + MOD(O.K, 3)) AS T ON TRUE";
    let (alone, parted) = both(left, true);
    assert!(alone.iter().any(|r| r.ends_with(",NULL")), "rows padded");
    assert_eq!(parted, alone);
    let limited = "SELECT O.K, T.R FROM O, LATERAL (SELECT R FROM I WHERE I.G = O.G) AS T FETCH FIRST 50 ROWS ONLY";
    let (alone, parted) = both(limited, true);
    assert_eq!(alone.len(), 50);
    assert_eq!(parted, alone);
}

/// Verifies: [DESIGN] RULES.md D1605. A lateral query that fails for some
/// outer rows raises on four threads the error it raises alone, that of
/// the first such row in the outer order, whichever thread met a later
/// one first.
#[test]
fn a_failing_lateral_raises_the_first_error_alone() {
    let sql = "SELECT O.K, T.X FROM O, LATERAL (SELECT CASE WHEN MOD(O.K, 97) = 13 AND R = 5 \
               THEN CAST('bad' || CAST(O.K AS VARCHAR(9)) AS INTEGER) ELSE R END AS X FROM I WHERE I.G = O.G) AS T";
    let (alone, parted) = (tables(1), tables(4));
    let (once, many) = (failed(&alone, sql), failed(&parted, sql));
    assert!(once.msg.contains("bad13"), "the first row's: {}", once.msg);
    assert_eq!((many.code, many.msg), (once.code, once.msg));
}

/// Verifies: [DESIGN] RULES.md D1605. A lateral query invoking a routine is
/// no step of a part, and runs as the plan alone runs it.
#[test]
fn a_lateral_invoking_a_routine_stays_on_the_statement_thread() {
    let sql = "SELECT O.K, T.R FROM O, LATERAL (SELECT PLUS(R) AS R FROM I WHERE I.G = O.G) AS T";
    let (alone, parted) = (tables(1), tables(4));
    for s in [&alone, &parted] {
        s.run("CREATE FUNCTION PLUS (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X + 1").unwrap();
        s.commit().unwrap();
    }
    let shown = parted.physical_plan(sql, &Params::new()).unwrap();
    assert!(!shown.contains("cut by outer rows"), "{shown}");
    assert_eq!(rows(&parted, sql).unwrap(), rows(&alone, sql).unwrap());
}
