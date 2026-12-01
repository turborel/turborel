//! \[DESIGN\] Nearest reads cut into parts by their index (RULES.md D1579,
//! D1581). A read through an inverted index run on four threads gives the
//! rows it gives alone, with a condition the index is asked of and one it
//! is not, and EXPLAIN names the cut. A read whose parts find fewer rows
//! than it asks is run alone, so it searches wider as it would.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::rows;

/// The rows of the table.
const ROWS: u32 = 3_000;

/// `entries`, (dimension, weight) pairs, as a sparse vector of 100
/// dimensions of FLOAT32 weights.
fn sparse(entries: &[(u32, f64)]) -> String {
    let dims: Vec<String> = entries.iter().map(|(d, _)| d.to_string()).collect();
    let weights: Vec<String> = entries.iter().map(|(_, w)| format!("{w}")).collect();
    format!("TO_VECTOR('[100,[{}],[{}]]', 100, 'FLOAT32', 'SPARSE')", dims.join(","), weights.join(","))
}

/// A session of user A over table T (K, SV, C) of `ROWS` rows and its
/// inverted index TSV, run on `degree` threads in morsels of 64 rows.
fn table(degree: u32) -> Session {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, SV VECTOR(100, 257), C INTEGER)").unwrap();
    let s = db.session("A");
    s.run("SET SQL.FUNCTION_CALLS = 'ON'").unwrap();
    for first in (0..ROWS).step_by(250) {
        let values: Vec<String> = (first..first + 250)
            .map(|k| format!("({k}, {}, {})", sparse(&[(k % 37, 1.0 + f64::from(k % 101) / 10.0), (k % 11 + 50, 0.5)]), k % 3))
            .collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    s.run("CREATE VECTOR INDEX TSV ON T (SV) ORGANIZATION INVERTED").unwrap();
    s.commit().unwrap();
    for set in ["SET EXECUTOR.MORSEL_ROWS = 64", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        s.run(set).unwrap();
    }
    s.run(&format!("SET EXECUTOR.DEGREE = {degree}")).unwrap();
    s
}

/// The query nearest dimensions 7 and 55 by DOT, `first` rows, of `filter`
/// and `hint`.
fn nearest(filter: &str, hint: &str, first: u32) -> String {
    let near = sparse(&[(7, 1.0), (55, 0.25)]);
    format!("SELECT {hint} K, C FROM T {filter} ORDER BY VECTOR_DISTANCE(SV, {near}, 'DOT') FETCH APPROX FIRST {first} ROWS ONLY")
}

/// Verifies: [DESIGN] RULES.md D1579, D1581. FETCH APPROX through an
/// inverted index, alone, with a condition asked of the index as it
/// searches, and with one filtered after, gives on four threads the rows
/// it gives alone, in its order, and EXPLAIN shows the read a part cut by
/// rows of the index. Regression test (R-TEST-7): a nearest read was never
/// a part.
#[test]
fn a_nearest_read_cut_by_row_gives_the_rows_it_gives_alone() {
    let (alone, parted) = (table(1), table(4));
    for sql in
        [nearest("", "", 5), nearest("WHERE C = 1", "/*+ VECTOR_INFILTER */", 7), nearest("WHERE C = 2", "/*+ VECTOR_POSTFILTER */", 7)]
    {
        let shown = parted.physical_plan(&sql, &Params::new()).unwrap();
        assert!(shown.contains("Parallel  (degree=4, cut by rows of TSV)"), "{sql}:\n{shown}");
        let expected = rows(&alone, &sql).unwrap();
        assert!(!expected.is_empty(), "{sql}");
        assert_eq!(rows(&parted, &sql).unwrap(), expected, "{sql}");
    }
}

/// Verifies: [DESIGN] RULES.md D1579. A read asking more rows than its
/// condition keeps gets fewer from its parts, so it is run alone, which
/// searches wider and then reads the table exactly, and gives every row
/// the condition keeps, in order, as it does on one thread.
#[test]
fn a_read_its_parts_find_too_few_rows_for_is_run_alone() {
    let (alone, parted) = (table(1), table(4));
    let sql = nearest("WHERE K < 40 AND C = 0", "/*+ VECTOR_INFILTER */", 50);
    let expected = rows(&alone, &sql).unwrap();
    assert_eq!(expected.len(), 14, "every row the condition keeps");
    assert_eq!(rows(&parted, &sql).unwrap(), expected);
}
