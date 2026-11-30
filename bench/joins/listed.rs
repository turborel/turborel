//! The measurement behind `IN_SET_LEAST` (RULES.md D1067). An IN list of
//! 2 to 32 constants filters a table of `ROWS` rows, of integer keys and
//! of text keys, and a run's rate is the rows it filters a second. The
//! list holds keys spread over the table, so its rows are few. Run once
//! with every list judged by its set and once with every list an OR,
//! each by a build whose `IN_SET_LEAST` says so, the least length at
//! which the set's rate passes the OR's is the crossover of that type.

use super::harness::{Bench, Case};
use super::joined;
use turborel::db::Database;

/// Rows of the table the lists filter.
const ROWS: u64 = 200_000;
/// Rows inserted by one statement as the table is filled.
const BATCH: u64 = 1_000;
/// The list lengths swept.
const LENGTHS: std::ops::RangeInclusive<u64> = 2..=32;

/// Measures each length's list of integers and of texts.
pub fn sweep(bench: &Bench) {
    let db = database();
    let s = db.session("L");
    for length in LENGTHS {
        let keys: Vec<u64> = (0..length).map(|n| n * (ROWS / LENGTHS.end())).collect();
        let integers = keys.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
        let texts = keys.iter().map(|k| format!("'k{k}'")).collect::<Vec<_>>().join(", ");
        let numbered = format!("SELECT COUNT(*) FROM X WHERE K IN ({integers})");
        bench.measure(Case::new(format!("IN a list of {length} integers"), "rows"), || {
            joined(&s, &numbered);
            ROWS
        });
        let named = format!("SELECT COUNT(*) FROM X WHERE S IN ({texts})");
        bench.measure(Case::new(format!("IN a list of {length} texts"), "rows"), || {
            joined(&s, &named);
            ROWS
        });
    }
}

/// Schema L with X of `ROWS` rows, K their numbers and S each `k` and K.
fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION L CREATE TABLE X (K INTEGER NOT NULL, S VARCHAR(12) NOT NULL)").unwrap();
    let s = db.session("L");
    for first in (0..ROWS).step_by(BATCH as usize) {
        let rows: Vec<String> = (first..first + BATCH).map(|k| format!("({k}, 'k{k}')")).collect();
        s.run(&format!("INSERT INTO X VALUES {}", rows.join(", "))).unwrap();
    }
    s.commit().unwrap();
    db
}
