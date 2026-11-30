//! The measurement behind `MOST_HELD` (RULES.md D930). A kept query reads
//! one range of an index of T and keeps its first ten rows sorted, or
//! groups them by a column, the two reads that hold the range's rows, over
//! ranges of 1 to 4,096 rows. Run once with every range read direct and
//! once with none, the longest range whose direct read is still faster
//! bounds the rows a direct read holds.

use super::harness::{Bench, Case};
use turborel::db::{Database, Session};
use turborel::value::{Decimal, Value};

/// Rows of T.
const ROWS: u64 = 100_000;
/// Rows inserted by one statement as T is filled.
const BATCH: u64 = 1_000;
/// The ranges' lengths swept.
const LENGTHS: [u64; 10] = [1, 2, 4, 8, 16, 32, 64, 256, 1_024, 4_096];
/// Ranges read in one measured run.
const READS: u64 = 64;

/// Measures each length's sorted and grouped range.
pub fn sweep(bench: &Bench) {
    let db = database();
    let s = db.session("H");
    for (shape, sql) in [
        ("sorted", "SELECT K, V FROM T WHERE K BETWEEN ? AND ? ORDER BY V FETCH FIRST 10 ROWS ONLY"),
        ("grouped", "SELECT G, SUM(V) FROM T WHERE K BETWEEN ? AND ? GROUP BY G"),
    ] {
        let kept = s.prepare(sql).unwrap();
        for length in LENGTHS {
            bench.measure(Case::new(format!("range of {length} rows read and {shape}"), "rows"), || {
                for n in 0..READS {
                    let low = (n * 7_919) % (ROWS - length);
                    read(&s, &kept, (low, low + length - 1));
                }
                READS * length
            });
        }
    }
}

/// The rows `kept` gives of the range `low` to `high`, fetched.
fn read(s: &Session, kept: &turborel::db::Prepared, (low, high): (u64, u64)) {
    let number = |n: u64| Value::Exact(Decimal::new(i128::from(n), 0));
    let mut cursor = s.open_prepared(kept, &[number(low), number(high)]).unwrap();
    while cursor.fetch().unwrap().is_some() {}
    drop(cursor);
    s.commit().unwrap();
}

/// Schema H with T of `ROWS` rows, K its key, G one of 50 and V scattered.
fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION H CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER)").unwrap();
    let s = db.session("H");
    for first in (0..ROWS).step_by(BATCH as usize) {
        let rows: Vec<String> = (first..first + BATCH).map(|k| format!("({k}, {}, {})", k % 50, (k * 7_919) % ROWS)).collect();
        s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
    }
    s.commit().unwrap();
    db
}
