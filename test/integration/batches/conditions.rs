//! \[DESIGN\] The conditions' cache of the column store (RULES.md D3859).
//! A scan of a condition a scan before kept reads only the runs of each
//! frozen group that kept a row, and gives what the row store gives, as
//! rows are written, groups are written again and frozen anew, and other
//! sessions write at once. Off, nothing is kept or found.

use std::sync::atomic::{AtomicBool, Ordering};

use turborel::db::{Database, Session};
use turborel::threads::JobPolicy;
use turborel::value::Value;

use crate::common::{exec, number, rows, sorted};

/// Conditions a scan judges of a group's own columns, each its query.
const QUERIES: [&str; 4] = [
    "SELECT K, N FROM {t} WHERE K BETWEEN 100 AND 1999",
    "SELECT K FROM {t} WHERE N = 5",
    "SELECT K, S FROM {t} WHERE S = 's3' AND K < 3000",
    "SELECT K FROM {t} WHERE K < 50 OR K > 4950",
];

/// Tables R, of the row store, and C, of the column store in groups of
/// 2048, of schema A, alike, of 5000 rows, N null for every 9th, frozen in
/// C.
fn tables(db: &Database) -> Session {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE R (K INTEGER, N INTEGER, S VARCHAR(20))
           CREATE TABLE C (K INTEGER, N INTEGER, S VARCHAR(20)) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)",
    )
    .unwrap();
    let a = db.session("A");
    for table in ["R", "C"] {
        for first in (0..5000).step_by(500) {
            let values: Vec<String> = (first..first + 500)
                .map(|k: i64| {
                    let n = if k % 9 == 0 { "NULL".to_owned() } else { (k % 1000).to_string() };
                    format!("({k}, {n}, 's{}')", k % 13)
                })
                .collect();
            a.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
        }
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    a
}

/// Asserts C answers each of `QUERIES` as R does.
fn alike(s: &Session, why: &str) {
    for query in QUERIES {
        assert_eq!(sorted(s, &query.replace("{t}", "C")), sorted(s, &query.replace("{t}", "R")), "{why}: {query}");
    }
}

/// The groups found in the cache and not, and its bytes.
fn counted(db: &Database) -> (u64, u64, u64) {
    let c = db.counted();
    (c.condition_hits, c.condition_misses, c.condition_bytes)
}

/// Verifies: [DESIGN] RULES.md D3859. A scan of a condition kept gives
/// what the row store gives and finds its groups in the cache. So it does
/// as frozen rows are deleted and changed, as a change makes a row match,
/// as rows are added past the groups, and as a group is written again,
/// whose new entry is not found until a scan keeps it. Off, the scans give
/// the same, find nothing, and the cache holds nothing.
#[test]
fn a_kept_condition_gives_what_a_scan_gives() {
    let db = Database::new();
    let a = tables(&db);
    alike(&a, "kept");
    let (hits, misses, bytes) = counted(&db);
    assert!(misses > 0 && bytes > 0, "kept as the groups were judged");
    alike(&a, "found");
    let (found, _, _) = counted(&db);
    assert!(found > hits, "found again");
    for table in ["R", "C"] {
        exec(&a, &format!("DELETE FROM {table} WHERE K = 120 OR K = 4999")).unwrap();
        exec(&a, &format!("UPDATE {table} SET N = 5 WHERE K = 2600")).unwrap();
        exec(&a, &format!("UPDATE {table} SET K = 30 WHERE K = 3000")).unwrap();
        exec(&a, &format!("INSERT INTO {table} VALUES (7, 5, 's3'), (4990, NULL, 's3')")).unwrap();
    }
    alike(&a, "its own changes");
    a.commit().unwrap();
    alike(&a, "committed");
    db.maintain().unwrap();
    alike(&a, "frozen again");
    let (_, before, _) = counted(&db);
    // A fifth of the first group changed, so it is written again.
    for table in ["R", "C"] {
        exec(&a, &format!("UPDATE {table} SET N = 5 WHERE K BETWEEN 200 AND 699")).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    alike(&a, "written again");
    let (_, after, _) = counted(&db);
    assert!(after > before, "the group written again is not found");
    alike(&a, "kept again");
    db.set_setting("EXECUTOR.CONDITION_CACHE", &Value::Char("OFF".into())).unwrap();
    let (off, _, held) = counted(&db);
    assert_eq!(held, 0, "off, it holds nothing");
    alike(&a, "off");
    let (still, _, held) = counted(&db);
    assert_eq!((still, held), (off, 0), "off, nothing is found or kept");
    db.set_setting("EXECUTOR.CONDITION_CACHE", &Value::Char("ON".into())).unwrap();
    db.set_setting("EXECUTOR.CONDITION_CACHE_BYTES", &number(0)).unwrap();
    alike(&a, "bound to nothing");
    assert_eq!(counted(&db).2, 0, "nothing kept past its bound");
}

/// Verifies: [DESIGN] RULES.md D3859, writes at once. As another session
/// moves N = 5 from one row of a pair to the other in each transaction,
/// adds rows past the groups and freezes them, a session reading the rows
/// of N = 5 again and again, their groups kept, always finds four.
#[test]
fn a_kept_condition_holds_under_writes_at_once() {
    let db = Database::new();
    let a = tables(&db);
    let pairs = [(5, 6), (1005, 1006), (2005, 2006), (3005, 3006)];
    let query = "SELECT K FROM C WHERE N = 5";
    assert_eq!(rows(&a, query).unwrap().len(), 4);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let w = db.session("A");
            for round in 0..60_i64 {
                for (x, y) in pairs {
                    exec(&w, &format!("UPDATE C SET N = CASE WHEN N = 5 THEN 6 ELSE 5 END WHERE K = {x} OR K = {y}")).unwrap();
                }
                let more: Vec<String> = (0..100).map(|n| format!("({}, 7, 's1')", 10_000 + round * 100 + n)).collect();
                exec(&w, &format!("INSERT INTO C VALUES {}", more.join(", "))).unwrap();
                w.commit().unwrap();
                if round % 10 == 9 {
                    db.maintain().unwrap();
                }
            }
            done.store(true, Ordering::Release);
        });
        let r = db.session("A");
        let mut reads = 0_u32;
        while !done.load(Ordering::Acquire) || reads < 20 {
            assert_eq!(rows(&r, query).unwrap().len(), 4, "read {reads}");
            r.commit().unwrap();
            reads += 1;
        }
        writer.join().unwrap();
    });
    let (hits, _, _) = counted(&db);
    assert!(hits > 0, "the groups found");
}
