//! The measurements behind reads and writes over ranges (RULES.md D3774,
//! D3775). Three ranges are databases of this process, linked by channels
//! (`turborel_test_support::spans`). Range 1 holds the keys of T below
//! `SPLIT`, range 2 those from it below twice it, and range 3 the rest.
//!
//! First, point reads and short range reads of keys range 1 holds, on the
//! ranged database and on one with no ranges, which should run alike, as
//! a read of keys its own range holds takes every path an unranged one
//! does. Then a join of `JOINED` rows of L, on the range its tag puts its
//! keys on, with the rows of T they name on ranges 2 and 3, its messages
//! counted. Then inserts of `WRITTEN` rows
//! on range 2 in one statement, with CLUSTER.BATCH_CHANGES swept from 64
//! to 16384 under a delay of each message of 0.1, 1 and 10 ms, to check
//! where a batch stops paying (`settings/cluster.rs`).

use std::sync::Arc;
use std::time::Duration;

use super::harness::{Bench, Case, note};
use turborel::catalog::QualifiedName;
use turborel::db::{Database, Prepared, Session};
use turborel::log::MemoryLog;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

/// The first key past range 1's.
const SPLIT: i64 = 10_000_000;
/// Rows of T on range 1.
const ROWS: i64 = 100_000;
/// Rows of L joined.
const JOINED: i64 = 10_000;
/// Rows inserted on range 2 by one statement, as many as the largest
/// batch swept, so each batch size sends a count of its own.
const WRITTEN: i64 = 16_384;
/// Reads in one measured run.
const READS: i64 = 10_000;
/// The batches of changes swept.
const BATCHES: [i64; 9] = [64, 128, 256, 512, 1_024, 2_048, 4_096, 8_192, 16_384];
/// The delays of a message swept, in microseconds.
const DELAYS: [u64; 3] = [100, 1_000, 10_000];

/// The schema of T and L.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION R
    CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER, C CHAR(60))
    CREATE TABLE L (A INTEGER NOT NULL PRIMARY KEY, B INTEGER)";

fn number(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// Measures reads of local keys, the join's messages and the batch sweep.
pub fn sweep(bench: &Bench) {
    let plain = logged();
    plain.schema(SCHEMA).unwrap();
    fill(&plain.session("R"));
    let (dbs, ranges) = three();
    fill(&dbs[0].session("R"));
    for (name, db) in [("unranged", &plain), ("ranged", &dbs[0])] {
        let s = db.session("R");
        let point = s.prepare("SELECT V, C FROM T WHERE K = ?").unwrap();
        bench.measure(Case::new(format!("point read, {name}"), "reads"), || {
            (0..READS).for_each(|n| read(&s, &point, &[number(n * 7_919 % ROWS)]));
            READS as u64
        });
        let range = s.prepare("SELECT SUM(V) FROM T WHERE K BETWEEN ? AND ?").unwrap();
        bench.measure(Case::new(format!("range of 100 rows, {name}"), "reads"), || {
            (0..READS / 10).for_each(|n| {
                let low = n * 7_919 % (ROWS - 100);
                read(&s, &range, &[number(low), number(low + 99)]);
            });
            (READS / 10) as u64
        });
    }
    joined(bench, &dbs[0], &ranges);
    // Past the keys of T the join put on range 2, each insert past the
    // last, every run of every case well within the range's keys.
    let mut next = SPLIT + JOINED;
    for delay in DELAYS {
        ranges.delay(Duration::from_micros(delay));
        let s = dbs[0].session("R");
        for batch in BATCHES {
            s.run(&format!("SET CLUSTER.BATCH_CHANGES = {batch}")).unwrap();
            let case = Case::new(format!("insert on range 2, {delay} us, batch {batch}"), "rows");
            bench.measure(case, || {
                let rows: Vec<String> = (next..next + WRITTEN).map(|k| format!("({k}, {k}, 'x')")).collect();
                next += WRITTEN;
                s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
                s.commit().unwrap();
                WRITTEN as u64
            });
        }
    }
    ranges.delay(Duration::ZERO);
}

/// The join of L with the rows of T it names on ranges 2 and 3, its
/// messages and its rate.
fn joined(bench: &Bench, db: &Database, ranges: &LocalRanges) {
    let s = db.session("R");
    let named = |a: i64| if a % 2 == 0 { SPLIT + a } else { 2 * SPLIT + a };
    for first in (0..JOINED).step_by(1_000) {
        let ls: Vec<String> = (first..first + 1_000).map(|a| format!("({a}, {})", named(a))).collect();
        let ts: Vec<String> = (first..first + 1_000).map(|a| format!("({}, {a}, 'x')", named(a))).collect();
        s.run(&format!("INSERT INTO L VALUES {}", ls.join(", "))).unwrap();
        s.run(&format!("INSERT INTO T VALUES {}", ts.join(", "))).unwrap();
    }
    s.commit().unwrap();
    let join = s.prepare("SELECT COUNT(*), SUM(T.V) FROM L, T WHERE T.K = L.B").unwrap();
    let before = ranges.messages();
    read(&s, &join, &[]);
    note(&format!("join of {JOINED} rows of L with rows of T on ranges 2 and 3: {} messages", ranges.messages() - before));
    bench.measure(Case::new("join of L with T on ranges 2 and 3", "rows"), || {
        read(&s, &join, &[]);
        JOINED as u64
    });
}

/// The rows `kept` gives of `values`, fetched.
fn read(s: &Session, kept: &Prepared, values: &[Value]) {
    let mut cursor = s.open_prepared(kept, values).unwrap();
    while cursor.fetch().unwrap().is_some() {}
    drop(cursor);
    s.commit().unwrap();
}

/// `ROWS` rows of T on range 1.
fn fill(s: &Session) {
    for first in (0..ROWS).step_by(1_000) {
        let rows: Vec<String> = (first..first + 1_000).map(|k| format!("({k}, {}, 'row {k}')", k * 7 % 1_000)).collect();
        s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
    }
    s.commit().unwrap();
}

/// A database of no rows, logged in memory as each range is, so the
/// unranged one pays what a ranged one pays but its ranges.
fn logged() -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db
}

/// The three ranges, range 1's database given the ranger, T and L made on
/// each with the tags range 1 drew, and each told its bounds.
fn three() -> ([Database; 3], Arc<LocalRanges>) {
    let dbs = [logged(), logged(), logged()];
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &dbs[1]);
    ranges.hold(3, &dbs[2]);
    let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
    dbs[0].set_ranger(Some(given)).unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let name = |t: &str| QualifiedName { auth: "R".into(), ident: t.into() };
    let tags: Vec<(QualifiedName, u64)> = ["T", "L"].iter().map(|t| (name(t), dbs[0].span_tag(&name(t)).unwrap().unwrap())).collect();
    for db in &dbs[1..] {
        db.session("R").set_span_tags(tags.clone()).unwrap();
        db.schema(SCHEMA).unwrap();
    }
    let key = |k: i64| dbs[0].span_key(&name("T"), &[number(k)]).unwrap();
    let (low, high) = (key(SPLIT), key(2 * SPLIT));
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(low.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low, high: Some(high.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: high, high: None }, (2, 0))).unwrap();
    (dbs, ranges)
}
