//! The progress of a scan read between its batches, of a sort and of a
//! load, and of a statement ended.

use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;

use turborel::db::Database;
use turborel::exec::progress::LOAD;

use super::{done, recorded, rising};
use crate::common::rows;

/// The rows of T, a few of the executor's batches.
const ROWS: u64 = 12_000;
/// The rows of each INSERT filling T, fewer than a load's.
const CHUNK: u64 = 500;

/// A database of S's tables T and U, of a column K, T of `ROWS` rows read
/// on one thread.
fn filled() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER) CREATE TABLE U (K INTEGER)").unwrap();
    let s = db.session("S");
    for first in (0..ROWS).step_by(usize::try_from(CHUNK).unwrap()) {
        let values: Vec<String> = (first..first + CHUNK).map(|k| format!("({k})")).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md D2641, D2642. A scan held between its
/// batches by the test hook shows, read from another thread at each
/// hold, its rows done rising batch by batch to all it read, of the
/// plan its statement noted and the rows the planner estimated. The
/// statement ended, its session lists nothing.
#[test]
fn a_held_scan_shows_its_rows_rising() {
    let db = filled();
    let s = db.session("S");
    s.run("SET EXECUTOR.DEGREE = 1").unwrap();
    let (held, holds) = sync_channel::<()>(0);
    let (go, goes) = sync_channel::<()>(0);
    let (held, goes) = (Mutex::new(held), Mutex::new(goes));
    let stop = s.canceller();
    let reader = thread::spawn(move || {
        let mut seen = Vec::new();
        while holds.recv().is_ok() {
            seen.push(stop.activity().progress());
            go.send(()).unwrap();
        }
        seen
    });
    db.pace_progress(Some(Arc::new(move || {
        held.lock().unwrap().send(()).unwrap();
        goes.lock().unwrap().recv().unwrap();
    })))
    .unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T WHERE K >= 0").unwrap(), [ROWS.to_string()]);
    // The hook dropped, the reader is told no more holds come.
    db.pace_progress(None).unwrap();
    let seen = reader.join().unwrap();
    let scanned = done(&seen, "SeqScan");
    assert!(scanned.len() >= 3, "a hold at each batch: {seen:?}");
    assert!(scanned.windows(2).all(|w| w[0].0 < w[1].0), "rising at each: {scanned:?}");
    assert_eq!(scanned.last().map(|r| r.0), Some(ROWS), "all it read: {scanned:?}");
    assert!(seen.iter().flatten().all(|p| p.plan.is_some() && p.estimated.is_some()), "{seen:?}");
    assert_eq!(s.canceller().activity().progress(), [], "ended");
}

/// Verifies: [EXTENSION] RULES.md D2641. A sort counts the rows it takes
/// in, rising to all its input's, against its input's estimate, and the
/// scan under it counts its own, numbered after the sort as the plan's
/// nodes are in preorder. Every run names its plan by the same identifier,
/// whether its statement was sampled for the CPU clock or not (D2545).
#[test]
fn a_sort_counts_the_rows_it_takes() {
    let db = filled();
    let s = db.session("S");
    s.run("SET EXECUTOR.DEGREE = 1").unwrap();
    let seen = recorded(&db, &s, "SELECT K FROM T ORDER BY K DESC");
    let sorted = done(&seen, "Sort");
    assert!(!sorted.is_empty() && rising(&sorted), "{seen:?}");
    assert_eq!(sorted.iter().map(|r| r.0).max(), Some(ROWS), "{sorted:?}");
    assert!(sorted.iter().all(|r| r.1.is_some()), "{sorted:?}");
    let last = seen.last().unwrap();
    let id = |kind: &str| last.iter().find(|p| p.kind == kind).map(|p| p.node);
    assert!(id("Sort") < id("SeqScan"), "{last:?}");
    // Runs past a session's first two are mostly not sampled for the CPU
    // clock, so their plans are not hashed for their tallies, and each
    // still names its plan, the same on every run.
    let plans: Vec<Option<u64>> =
        (0..4).flat_map(|_| recorded(&db, &s, "SELECT K FROM T ORDER BY K DESC")).flatten().map(|p| p.plan).collect();
    assert!(plans.iter().all(|p| p.is_some() && *p == plans[0]), "{plans:?}");
}

/// Verifies: [EXTENSION] RULES.md D2644. A load counts the rows it writes
/// against the rows it holds, rising to all of them, beside the scan
/// finding them, and leaves no progress once ended.
#[test]
fn a_load_counts_the_rows_it_writes() {
    let db = filled();
    let s = db.session("S");
    let seen = recorded(&db, &s, "INSERT INTO U SELECT K FROM T");
    let loaded = done(&seen, LOAD);
    assert!(!loaded.is_empty() && rising(&loaded), "{seen:?}");
    assert_eq!(loaded.last(), Some(&(ROWS, Some(ROWS))), "{loaded:?}");
    assert!(seen.iter().flatten().filter(|p| p.kind == LOAD).all(|p| p.plan.is_none() && p.node == 0), "{seen:?}");
    assert_eq!(done(&seen, "SeqScan").iter().map(|r| r.0).max(), Some(ROWS), "{seen:?}");
}
