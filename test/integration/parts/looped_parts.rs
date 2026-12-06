//! \[DESIGN\] Index nested-loop joins over a part run in parallel probe on
//! its threads (RULES.md D1114), and one over a stream is a step of its
//! pipeline, the operators over it in the part too (RULES.md D3989). The
//! rows they give, their order and the errors they raise are those of the
//! joins run alone.

use turborel::db::{Database, Session};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::serial_then_parallel;

/// Tables B, of the column store, and R, of the row store, alike, of 6000
/// rows. K is a key, G one of 40 and N one of 100. D holds 30000 rows, K
/// its primary key and V one of 7. An index's probes are priced low.
fn tables() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    // Probes made cheap, as of a table too large to scan for a few rows.
    db.set_setting("PLANNER.INDEX_DESCENT_COST", &Value::Approx(0.01_f64)).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE B (K INTEGER PRIMARY KEY, G INTEGER, N INTEGER) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)
           CREATE TABLE R (K INTEGER PRIMARY KEY, G INTEGER, N INTEGER)
           CREATE TABLE D (K INTEGER PRIMARY KEY, V INTEGER)",
    )
    .unwrap();
    let a = db.session("A");
    for table in ["B", "R"] {
        let values: Vec<String> = (0_i64..6000).map(|k| format!("({}, {}, {})", k * 5, k % 40, k * 7919 % 100)).collect();
        a.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
    }
    let values: Vec<String> = (0_i64..30000).map(|k| format!("({k}, {})", k % 7)).collect();
    a.run(&format!("INSERT INTO D VALUES {}", values.join(", "))).unwrap();
    a.commit().unwrap();
    db.maintain().unwrap();
    (db, a)
}

/// Whether `shown`, a plan, has an index nested-loop join and a part run
/// in parallel, the join a step of the part's pipeline or over it.
fn looped(shown: &str) -> bool {
    shown.contains("IndexNestedLoop") && shown.contains("Parallel")
}

/// Whether `shown`, a plan, runs its operator `operator` and an index
/// nested-loop join below it in one part, its first, the operator's line
/// after the part's and before the join's.
fn in_one_part(shown: &str, operator: &str) -> bool {
    let at = |text: &str| shown.find(text);
    let (Some(part), Some(op), Some(join)) = (at("Parallel"), at(operator), at("IndexNestedLoop")) else { return false };
    part < op && op < join
}

/// Verifies: [X3.135-1986 §5.20 GR2b] (RULES.md D1114, D3985) an inner
/// join, a LEFT join, a semi join and an antijoin by an index, and a chain
/// of them, over a part run in parallel give the rows they give run alone,
/// in their order, under a grouping and as they come; of either store, as
/// the left operand of such a join is a part of the column store too.
#[test]
fn index_joins_over_a_part_give_their_rows_in_order() {
    let (_db, a) = tables();
    for table in ["B", "R"] {
        for shape in [
            "SELECT {t}.K, D.V FROM {t} JOIN D ON D.K = {t}.K WHERE {t}.N < 30",
            "SELECT {t}.G, COUNT(*), SUM(D.V) FROM {t} JOIN D ON D.K = {t}.K WHERE {t}.N < 30 GROUP BY {t}.G",
            "SELECT {t}.K, D.V FROM {t} LEFT JOIN D ON D.K = {t}.K AND D.V > 2 WHERE {t}.N < 30",
            "SELECT {t}.K FROM {t} WHERE {t}.N < 30 AND EXISTS (SELECT * FROM D WHERE D.K = {t}.K AND D.V <> {t}.G)",
            "SELECT {t}.K FROM {t} WHERE {t}.N < 30 AND NOT EXISTS (SELECT * FROM D WHERE D.K = {t}.K AND D.V = 3)",
            "SELECT {t}.K, D.V FROM {t} JOIN D ON D.K = {t}.K WHERE {t}.N < 30 AND EXISTS (SELECT * FROM D AS E WHERE E.K = D.K AND E.V <> {t}.G)",
        ] {
            let sql = shape.replace("{t}", table);
            let (alone, together, shown) = serial_then_parallel(&a, &sql);
            // The left of a join that probes on threads is a part of
            // either store (RULES.md D3985).
            assert!(looped(&shown), "{sql}\n{shown}");
            assert!(alone.as_ref().is_ok_and(|r| !r.is_empty()), "{sql}: {alone:?}");
            assert_eq!(alone, together, "{sql}");
        }
    }
}

/// Verifies: [X3.135-1986 §5.22 GR2] (RULES.md D3989) a grouping, and a
/// sort, over an index join over a stream run in the part its pipeline
/// is, the join a step of it, of either store, and give the rows they give
/// run alone. The grouping over such a join ran on the statement's
/// thread alone while the workers waited (R-TEST-7).
#[test]
fn a_grouping_over_an_index_join_runs_in_its_part() {
    let (_db, a) = tables();
    for table in ["B", "R"] {
        let grouped =
            format!("SELECT {table}.G, COUNT(*), SUM(D.V) FROM {table} JOIN D ON D.K = {table}.K WHERE {table}.N < 30 GROUP BY {table}.G");
        let (alone, together, shown) = serial_then_parallel(&a, &grouped);
        assert!(in_one_part(&shown, "Aggregate"), "{grouped}\n{shown}");
        assert!(alone.as_ref().is_ok_and(|r| r.len() == 40), "{grouped}: {alone:?}");
        assert_eq!(alone, together, "{grouped}");
        let sorted = format!("SELECT {table}.K, D.V FROM {table} JOIN D ON D.K = {table}.K WHERE {table}.N < 30 ORDER BY D.V, {table}.K");
        let (alone, together, shown) = serial_then_parallel(&a, &sorted);
        assert!(in_one_part(&shown, "Sort"), "{sorted}\n{shown}");
        assert_eq!(alone, together, "{sorted}");
    }
}

/// Verifies: [X3.135-1986 §5.9 GR5] (RULES.md D1114, D3989, D15) an index
/// join over a part whose left operand divides by zero for some row raises
/// what it raises run alone, a step of its left's stream and over a
/// grouping, whose part it probes on the threads of.
#[test]
fn an_index_join_over_a_part_raises_as_alone() {
    let (_db, a) = tables();
    let streamed = "SELECT L.K, L.X, D.V FROM (SELECT K, 10 / (K - 15000) AS X FROM R WHERE N < 30) AS L JOIN D ON D.K = L.K";
    let grouped = "SELECT L.K, L.X, D.V FROM (SELECT MIN(K) AS K, 10 / (MIN(K) - 25) AS X FROM R GROUP BY G) AS L JOIN D ON D.K = L.K";
    for sql in [streamed, grouped] {
        let (alone, together, shown) = serial_then_parallel(&a, sql);
        assert!(looped(&shown), "{shown}");
        assert_eq!(alone, Err(turborel::error::Code::Data), "{shown}");
        assert_eq!(alone, together, "{shown}");
    }
    let (_, _, shown) = serial_then_parallel(&a, grouped);
    let below = shown.find("IndexNestedLoop").is_some_and(|at| shown.get(at..).is_some_and(|rest| rest.contains("Parallel")));
    assert!(below, "the grouping a part below the join: {shown}");
}

/// Verifies: [X3.135-1986 §5.20 GR2b] (RULES.md D3985) a join of two
/// tables, its first of many rows and its second filtered to few, probes
/// the first's index by the second's rows, on the threads of the second's
/// part, and gives the rows of the join with its tables in the other
/// order, its columns in their own order.
#[test]
fn a_join_of_two_tables_probes_the_first_by_the_second() {
    let (_db, a) = tables();
    for table in ["B", "R"] {
        let sql = format!("SELECT D.K, D.V, {table}.G FROM D JOIN {table} ON D.K = {table}.K WHERE {table}.N = 3 ORDER BY 1");
        let swapped = format!("SELECT D.K, D.V, {table}.G FROM {table} JOIN D ON D.K = {table}.K WHERE {table}.N = 3 ORDER BY 1");
        let (alone, together, shown) = serial_then_parallel(&a, &sql);
        assert!(shown.contains("IndexNestedLoop A.D"), "{sql}\n{shown}");
        assert!(looped(&shown), "{sql}\n{shown}");
        assert!(alone.as_ref().is_ok_and(|r| r.len() == 60), "{sql}: {alone:?}");
        assert_eq!(alone, together, "{sql}");
        let (other, _, _) = serial_then_parallel(&a, &swapped);
        assert_eq!(alone, other, "{sql}");
    }
}
