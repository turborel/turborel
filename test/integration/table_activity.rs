//! INFORMATION_SCHEMA.TABLE_ACTIVITY (RULES.md D2680 to D2683). Each base
//! table's scans, the rows they read and the rows written, counted where
//! the work is and summed as the view is read; a column store's groups
//! read, passed over and frozen; who sees which table; that reading the
//! view gathers no statistics; and how long the counts last.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::threads::JobPolicy;

use crate::common::rows;

mod counting;
mod lasting;
mod shown;

/// The instant the clock stands at, 2024-02-29 12:34:56.789012 UTC.
const NOW: i64 = 1_709_210_096_789_012;

/// A database whose owner is OWNER, its clock at `NOW`, its maintenance
/// run only as a test asks. X's table T has 1,000 rows, K from 0 to 999
/// and V 'v' and K, with an index on K. X's table U has 10 rows, K from 1
/// to 10, and no index.
fn owned() -> (Database, Arc<FixedClock>) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    let clock = Arc::new(FixedClock::at(NOW));
    db.set_clock(Arc::clone(&clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER, V CHARACTER VARYING(20)) CREATE TABLE U (K INTEGER)").unwrap();
    let x = db.session("X");
    x.run("CREATE INDEX T_K ON T (K)").unwrap();
    let values: Vec<String> = (0..1000).map(|k| format!("({k}, 'v{k}')")).collect();
    x.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    x.run("INSERT INTO U VALUES (1), (2), (3), (4), (5), (6), (7), (8), (9), (10)").unwrap();
    x.commit().unwrap();
    (db, clock)
}

/// The counts of `table` of schema X as OWNER reads them, its scans, rows
/// read, inserted, updated and deleted, in that order.
fn counts(db: &Database, table: &str) -> [u64; 5] {
    let sql = format!(
        "SELECT SCANS, ROWS_READ, ROWS_INSERTED, ROWS_UPDATED, ROWS_DELETED FROM INFORMATION_SCHEMA.TABLE_ACTIVITY \
         WHERE TABLE_SCHEMA = 'X' AND TABLE_NAME = '{table}'"
    );
    let read = rows(&db.session("OWNER"), &sql).unwrap();
    assert_eq!(read.len(), 1, "one row of {table}: {read:?}");
    let each: Vec<u64> = read[0].split(',').map(|n| n.parse().unwrap()).collect();
    each.try_into().unwrap()
}

/// What `after` counted past `before`, count by count.
fn since(before: [u64; 5], after: [u64; 5]) -> [u64; 5] {
    std::array::from_fn(|at| after[at] - before[at])
}
