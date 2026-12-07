//! Cancelling a running statement (RULES.md D44) from another thread, as
//! it reads, as its cursor is fetched from, and as it waits for a lock.
//! Then the limits STATEMENT.TIMEOUT_MS and LOCKS.TIMEOUT_MS.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use turborel::db::{Database, Session};
use turborel::error::{Code, Result};
use turborel::index::{BTreeMethod, Entries, Index, IndexMethod, Key, KeyOrder, Probe};
use turborel::storage::RowId;
use turborel::txn::{LockWait, Stop};
use turborel::value::{CompOp, DataType};

use crate::common::{arm, disarm, gated, locked, rows};

/// Verifies: [X3.135-1986 §7.3 GR3b i]; [DESIGN] RULES.md D44. A statement
/// canceled from another thread as it reads fails (SQLCODE -920,
/// SQLSTATE TB920) and is undone, its changes gone. Its transaction goes
/// on, and the session's next statement runs. A cancel with nothing
/// running stops nothing.
#[test]
fn a_statement_cancelled_as_it_reads_is_undone() {
    let (db, gate, heard, go) = gated();
    let s = db.session("X");
    s.canceller().cancel();
    s.run("INSERT INTO G VALUES (4)").unwrap();
    arm(&gate);
    let canceller = s.canceller();
    let cancelling = std::thread::spawn(move || {
        heard.recv().unwrap();
        canceller.cancel();
        go.send(()).unwrap();
    });
    let failed = s.run("UPDATE G SET K = K + 10").unwrap_err();
    cancelling.join().unwrap();
    assert_eq!((failed.code, failed.sqlstate().as_str()), (Code::Cancelled, "TB920"));
    assert_eq!(rows(&s, "SELECT K FROM G ORDER BY K"), Ok(vec!["1".into(), "2".into(), "3".into(), "4".into()]), "undone, the insert kept");
}

/// Verifies: [DESIGN] RULES.md D44. A statement whose scan is told its
/// conditions looks for a cancel as it reads each row, as an unfiltered
/// scan does. A query read row by row, canceled as it reads, fails
/// (SQLCODE -920). A searched DELETE, canceled as it reads its object
/// rows, fails before it finds that none match.
#[test]
fn a_filtered_scan_cancelled_as_it_reads_fails() {
    assert_eq!(cancelled_as_it_reads(|s| rows(s, "SELECT K FROM G WHERE K > 0").err()), Some(Code::Cancelled), "a query");
    let deleted = cancelled_as_it_reads(|s| s.run("DELETE FROM G WHERE K > 100").err().map(|e| e.code));
    assert_eq!(deleted, Some(Code::Cancelled), "a DELETE");
}

/// The error of `run`, on a session of `gated()`'s database reading row by
/// row, canceled once its scan reaches the second row. The table's rows are
/// checked to be left as they were.
fn cancelled_as_it_reads(run: impl Fn(&Session) -> Option<Code>) -> Option<Code> {
    let (db, gate, heard, go) = gated();
    let s = db.session("X");
    s.run("SET EXECUTOR.BATCHES = 'OFF'").unwrap();
    arm(&gate);
    let canceller = s.canceller();
    let cancelling = std::thread::spawn(move || {
        heard.recv().unwrap();
        canceller.cancel();
        go.send(()).unwrap();
    });
    let failed = run(&s);
    cancelling.join().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM G WHERE K > 0"), Ok(vec!["3".into()]));
    failed
}

/// Verifies: [DESIGN] RULES.md D44. A fetch of a cursor reading as it is
/// fetched from, canceled as it reads, fails (SQLCODE -920). Its rows were
/// cut short there, so every fetch after fails so too, none seeming the
/// last. A statement after runs.
#[test]
fn a_fetch_cancelled_as_it_reads_fails() {
    let (db, gate, heard, go) = gated();
    let s = db.session("X");
    arm(&gate);
    let mut cursor = s.open_cursor("SELECT K FROM G").unwrap();
    assert!(cursor.fetch().unwrap().is_some());
    let canceller = s.canceller();
    let cancelling = std::thread::spawn(move || {
        heard.recv().unwrap();
        canceller.cancel();
        go.send(()).unwrap();
    });
    assert_eq!(cursor.fetch().err().map(|e| e.code), Some(Code::Cancelled));
    cancelling.join().unwrap();
    assert_eq!(cursor.fetch().err().map(|e| e.code), Some(Code::Cancelled), "cut short");
    drop(cursor);
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM G"), Ok(vec!["3".into()]));
}

/// An index method, the B-link tree's, whose searches count the entries
/// read and, as the second is, cancel the statement `stop` holds.
struct Halting {
    inner: BTreeMethod,
    read: Arc<AtomicUsize>,
    stop: Arc<Mutex<Option<Arc<Stop>>>>,
}

/// An index of `Halting`.
struct HaltingIndex {
    inner: Arc<dyn Index>,
    read: Arc<AtomicUsize>,
    stop: Arc<Mutex<Option<Arc<Stop>>>>,
}

impl IndexMethod for Halting {
    fn name(&self) -> &'static str {
        "halting"
    }
    fn supports(&self, op: CompOp) -> bool {
        self.inner.supports(op)
    }
    fn ordered(&self) -> bool {
        true
    }
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>> {
        let inner = Arc::from(self.inner.create(columns)?);
        Ok(Box::new(HaltingIndex { inner, read: Arc::clone(&self.read), stop: Arc::clone(&self.stop) }))
    }
}

impl Index for HaltingIndex {
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        self.inner.insert(key, row)
    }
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        self.inner.remove(key, row)
    }
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        self.inner.rows(key)
    }
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        self.inner.estimate(probe)
    }
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Entries {
        let entries = Arc::clone(&self.inner).search(probe, order);
        Box::new(entries.inspect(move |_| {
            if self.read.fetch_add(1, Ordering::SeqCst) == 1 {
                self.stop.lock().unwrap().as_ref().unwrap().cancel();
            }
        }))
    }
}

/// Verifies: [DESIGN] RULES.md D34, D44. An index search is read as its
/// entries are taken, the statement looking for a cancel as each is read.
/// A query in the order of an index of 500 rows, canceled as the second
/// entry is read, fails (SQLCODE -920) having read few entries past it.
///
/// Regression test (R-TEST-7). Without the fix a search read every entry
/// of the index before the first was taken, and no cancel was looked for
/// meanwhile.
#[test]
fn an_index_search_cancelled_as_it_reads_stops_reading() {
    let (read, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(None)));
    let db = Database::new();
    let method = Halting { inner: BTreeMethod::in_memory(), read: Arc::clone(&read), stop: Arc::clone(&stop) };
    db.register_index_method(Box::new(method)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL, V INTEGER)").unwrap();
    let s = db.session("X");
    for k in 0..500 {
        s.run(&format!("INSERT INTO T VALUES ({k}, {k})")).unwrap();
    }
    s.commit().unwrap();
    s.run("CREATE INDEX T_K ON T (K) USING HALTING").unwrap();
    // A sort dear enough that the whole index is read for its order.
    db.with_cost_model(|c| c.sort_compare = 100.0_f64).unwrap();
    let plan = s.explain("SELECT K FROM T ORDER BY K", &turborel::params::Params::new()).unwrap();
    assert!(plan.contains("T_K"), "{plan}");
    *stop.lock().unwrap() = Some(s.canceller());
    assert_eq!(rows(&s, "SELECT K FROM T ORDER BY K"), Err(Code::Cancelled));
    assert!(read.load(Ordering::SeqCst) <= 3, "{} entries read", read.load(Ordering::SeqCst));
}

/// Verifies: [DESIGN] RULES.md D44, D3963. An index join looks for a
/// cancel as each probe begins and once every batch's rows of the entries
/// a probe reads, as a stream read by batch does. A join whose one probe
/// finds 3,000 entries, canceled as the second is read, fails (SQLCODE
/// -920) having read no more than a batch's rows and the two past it,
/// never the whole probe.
#[test]
fn an_index_join_cancelled_as_it_reads_stops_within_a_batch() {
    let (read, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(None)));
    let db = Database::new();
    let method = Halting { inner: BTreeMethod::in_memory(), read: Arc::clone(&read), stop: Arc::clone(&stop) };
    db.register_index_method(Box::new(method)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL, V INTEGER) CREATE TABLE L (K INTEGER NOT NULL)").unwrap();
    let s = db.session("X");
    let many = |from: u32, to: u32, key: &dyn Fn(u32) -> u32| {
        let values: Vec<String> = (from..to).map(|v| format!("({}, {v})", key(v))).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    };
    for chunk in 0..20 {
        many(chunk * 1000, chunk * 1000 + 1000, &|v| v + 10);
    }
    for chunk in 0..3 {
        many(chunk * 1000, chunk * 1000 + 1000, &|_| 7);
    }
    s.run("INSERT INTO L VALUES (7)").unwrap();
    s.commit().unwrap();
    s.run("CREATE INDEX T_K ON T (K) USING HALTING").unwrap();
    db.maintain().unwrap();
    let sql = "SELECT COUNT(*) FROM L, T WHERE T.K = L.K";
    let plan = s.explain(sql, &turborel::params::Params::new()).unwrap();
    assert!(plan.contains("IndexNestedLoop") && plan.contains("T_K"), "{plan}");
    read.store(0, Ordering::SeqCst);
    *stop.lock().unwrap() = Some(s.canceller());
    assert_eq!(rows(&s, sql), Err(Code::Cancelled));
    let entries = read.load(Ordering::SeqCst);
    assert!(entries <= turborel::storage::BATCH_ROWS + 2, "{entries} entries read");
}

/// Verifies: [DESIGN] RULES.md D28, D44. A statement waiting for a lock
/// another transaction holds, canceled, stops waiting and fails (SQLCODE
/// -920). The lock's holder is unaffected.
#[test]
fn a_statement_cancelled_as_it_waits_for_a_lock_stops_waiting() {
    let (db, holder) = locked();
    let waiter = db.session("X");
    let canceller = waiter.canceller();
    let waiting = std::thread::spawn(move || waiter.run("INSERT INTO L VALUES (2)").err().map(|e| e.code));
    // Canceled once it runs, as a cancel before it runs stops nothing.
    while !waiting.is_finished() {
        canceller.cancel();
        std::thread::yield_now();
    }
    assert_eq!(waiting.join().unwrap(), Some(Code::Cancelled));
    holder.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D44. A statement that runs longer than its
/// session's STATEMENT.TIMEOUT_MS, here waiting for a lock, is canceled
/// (SQLCODE -920) once the time is past, saying so. The session's next
/// statement runs, and 0 sets no limit.
#[test]
fn a_statement_past_its_timeout_is_cancelled() {
    let (db, holder) = locked();
    let waiter = db.session("X");
    waiter.run("SET STATEMENT.TIMEOUT_MS = 30").unwrap();
    let began = std::time::Instant::now();
    let failed = waiter.run("INSERT INTO L VALUES (2)").unwrap_err();
    assert!(began.elapsed() >= std::time::Duration::from_millis(30), "{:?}", began.elapsed());
    assert_eq!(failed.code, Code::Cancelled);
    assert!(failed.msg.contains("STATEMENT.TIMEOUT_MS"), "{}", failed.msg);
    holder.commit().unwrap();
    waiter.run("SET STATEMENT.TIMEOUT_MS = 0").unwrap();
    waiter.run("INSERT INTO L VALUES (2)").unwrap();
}

/// Verifies: [DESIGN] RULES.md D28, D44. A statement reading past its
/// STATEMENT.TIMEOUT_MS is canceled as it reads on (SQLCODE -920), and
/// undone. Its deadline may pass before its scan reaches the gate, when
/// making its plan takes longer on a busy machine. It is then canceled
/// before it reads, and tried again with a timeout twice as long, until
/// its scan is held at the gate past the timeout. One that waits for the
/// table's lock past its deadline is canceled so, its scan never reached.
///
/// Regression test (R-TEST-7). Without the fix the thread holding the scan
/// waited to hear it reach the gate, and of a statement canceled before
/// it did, waited for ever.
#[test]
fn a_statement_reading_past_its_timeout_is_cancelled() {
    assert!((0..10).map(|n| 20_u64 << n).any(|timeout| timed_out_reading(timeout, false)), "never held reading past its timeout");
    assert!(!timed_out_reading(20, true), "canceled as it waits for the lock");
}

/// Runs a statement of `timeout` milliseconds (STATEMENT.TIMEOUT_MS), its
/// scan held at the gate for twice as long, the table locked by another
/// transaction as it runs if `locked`. Checks that it is canceled
/// (SQLCODE -920) and undone, and gives whether its scan reached the gate.
fn timed_out_reading(timeout: u64, locked: bool) -> bool {
    let (db, gate, heard, go) = gated();
    let s = db.session("X");
    for k in 4..300 {
        s.run(&format!("INSERT INTO G VALUES ({k})")).unwrap();
    }
    s.commit().unwrap();
    db.set_lock_wait(LockWait::Wait).unwrap();
    let holder = db.session("X");
    if locked {
        holder.run("INSERT INTO G VALUES (0)").unwrap();
    }
    s.run(&format!("SET STATEMENT.TIMEOUT_MS = {timeout}")).unwrap();
    arm(&gate);
    let stalling = std::thread::spawn(move || {
        heard.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(timeout.saturating_mul(2)));
        go.send(()).unwrap();
    });
    let failed = s.run("UPDATE G SET K = K + 1000").unwrap_err();
    let reached = disarm(&gate);
    holder.rollback().unwrap();
    stalling.join().unwrap();
    assert_eq!(failed.code, Code::Cancelled);
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM G WHERE K > 1000"), Ok(vec!["0".into()]), "undone");
    reached
}

/// Verifies: [DESIGN] RULES.md D28. A statement that waits for a lock
/// longer than LOCKS.TIMEOUT_MS is refused (SQLCODE -911), saying so. Its
/// transaction goes on, and once the holder commits the statement runs.
#[test]
fn a_wait_for_a_lock_past_its_timeout_is_refused() {
    let (db, holder) = locked();
    let waiter = db.session("X");
    waiter.run("SET LOCKS.TIMEOUT_MS = 30").unwrap();
    let began = std::time::Instant::now();
    let failed = waiter.run("INSERT INTO L VALUES (2)").unwrap_err();
    assert!(began.elapsed() >= std::time::Duration::from_millis(30), "{:?}", began.elapsed());
    assert_eq!(failed.code, Code::Conflict);
    assert!(failed.msg.contains("LOCKS.TIMEOUT_MS"), "{}", failed.msg);
    holder.commit().unwrap();
    waiter.run("INSERT INTO L VALUES (2)").unwrap();
}

/// Verifies: [DESIGN] RULES.md D44. A query reading a recursive query's
/// result many times, as a product of it with itself does, is canceled
/// past its STATEMENT.TIMEOUT_MS as it reads (SQLCODE -920).
///
/// Regression test (R-TEST-7). Without the fix the result was read with no
/// look at the flag, so such a product of no table ran to its end.
#[test]
fn a_product_of_a_recursive_query_past_its_timeout_is_cancelled() {
    let db = Database::new();
    let s = db.session("X");
    s.run("SET STATEMENT.TIMEOUT_MS = 50").unwrap();
    let product = "WITH RECURSIVE C (N) AS (VALUES (CAST(1 AS INTEGER)) UNION ALL SELECT N + 1 FROM C WHERE N < 99) \
                   SELECT COUNT(*) FROM C A, C B, C D, C E";
    let began = std::time::Instant::now();
    let read = s.open_cursor(product).and_then(|mut cursor| cursor.fetch().map(drop));
    assert_eq!(read.as_ref().map_err(|e| e.code), Err(Code::Cancelled), "{read:?}");
    assert!(began.elapsed() < std::time::Duration::from_secs(20), "{:?}", began.elapsed());
}
