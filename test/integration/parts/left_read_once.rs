//! A semi join or an antijoin that builds its left operand, read by
//! morsels on several threads, reads each row of its left once when the
//! left outgrows the work area: a morsel a thread gathered past the grant
//! is read on from where it stopped, not again from its start (RULES.md
//! D1462). Of the shape of the orders' lines delivered late whose order
//! has no other supplier's line at all.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{exec, rows};

/// The lines written: four to an order.
const LINES: i64 = 40_000;

/// Table L of the column store: K, an order's key; S, one of 10
/// suppliers; C, the day a line was due, and R, the day it came, up to
/// six days after, more than three for 3 lines of 7.
fn table() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE L (K INTEGER, S INTEGER, C DATE, R DATE) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 4096)",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..LINES).step_by(2000) {
        let values: Vec<String> = (first..first + 2000)
            .map(|n| {
                let due = n % 300;
                let came = due + n * 13 % 7;
                format!(
                    "({}, {}, DATE '2000-01-01' + INTERVAL '{due}' DAY(3), DATE '2000-01-01' + INTERVAL '{came}' DAY(3))",
                    n.div_euclid(4),
                    n * 7 % 10
                )
            })
            .collect();
        a.run(&format!("INSERT INTO L VALUES {}", values.join(", "))).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    (db, a)
}

const LATE: &str = "SELECT COUNT(*), SUM(L1.S) FROM L AS L1 WHERE L1.R > L1.C + INTERVAL '3' DAY
    AND NOT EXISTS (SELECT * FROM L AS L3 WHERE L3.K = L1.K AND L3.S <> L1.S)";

/// The rows each scan of L gave as EXPLAIN ANALYZE ran `sql`, and its text.
fn scanned(a: &Session, sql: &str) -> (u64, String) {
    let analyzed = a.analyzed(sql, &Params::new()).unwrap();
    (analyzed.operators.iter().filter(|o| o.label.starts_with("SeqScan A.L")).map(|o| o.rows).sum(), analyzed.text)
}

/// Verifies: [DESIGN] (RULES.md D1462, D1070, D1150) an antijoin that
/// builds its left, read by morsels on 4 threads, gives the rows it gives
/// within a work area that holds its left once its left outgrows the
/// smallest work area, and its scans give no more rows than the table
/// holds: its left's rows are read once, and its right's once.
#[test]
fn a_left_past_the_work_area_is_read_once() {
    let (db, a) = table();
    for setting in ["SET EXECUTOR.DEGREE = 4", "SET EXECUTOR.MORSEL_ROWS = 1024", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        exec(&a, setting).unwrap();
    }
    exec(&a, "SET EXECUTOR.RUNTIME_FILTERS = 'OFF'").unwrap();
    let shown = a.physical_plan(LATE, &Params::new()).unwrap();
    assert!(shown.contains("HashRightAntiJoin") && shown.contains("Parallel  (degree=4)"), "{shown}");
    let held = rows(&a, LATE).unwrap();
    db.set_setting("MEMORY.WORK_BYTES", &Value::Exact(Decimal::new(65_536, 0))).unwrap();
    assert_eq!(rows(&a, LATE).unwrap(), held, "past the work area");
    let (given, text) = scanned(&a, LATE);
    let lines = u64::try_from(LINES).unwrap();
    assert!(given <= 2 * lines, "the scans gave {given} rows of a table of {lines}, read twice:\n{text}");
}
