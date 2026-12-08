//! \[EXTENSION\] A coordinator whose commit record could not be written
//! (RULES.md D4235). Three ranges are databases of this process, range
//! 1's the coordinator's, as in `unsynced.rs`, range 1 logging to a log
//! that refuses to append a commit record while it is told to, as a log
//! whose members are down does, or to sync one. The anchor's commit
//! refused is rolled back, so it keeps no decision, and every branch
//! rolls back, one whose ABORT was lost once it asks. One appended but not synced may stand, so it keeps its
//! decision and tells no branch to roll back. A branch prepared on
//! another range whose own commit record is refused stays to be decided,
//! its database taking no change until it is opened again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::catalog::QualifiedName;
use turborel::db::{Database, Standby};
use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::span::wire::{ABORT, Decision};
use turborel::span::{Bounds, Interval, Ranger};
use turborel::threads::JobPolicy;
use turborel::txn::LockWait;
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::{exec, rows};

/// The kind byte of a commit record, after the version byte.
const COMMIT: u8 = 4;

/// A log in memory that refuses to append a commit record while
/// `refusing` is set, and fails every sync once a commit record was
/// appended while `unsyncing` is, so a prepare record before it syncs.
#[derive(Default)]
struct Faulty {
    log: MemoryLog,
    refusing: AtomicBool,
    unsyncing: AtomicBool,
    failing: AtomicBool,
}

impl Log for Faulty {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        if self.refusing.load(Ordering::SeqCst) && record.get(1) == Some(&COMMIT) {
            return Err(SqlError::new(Code::Connection, "injected: the member is down"));
        }
        if self.unsyncing.load(Ordering::SeqCst) && record.get(1) == Some(&COMMIT) {
            self.failing.store(true, Ordering::SeqCst);
        }
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Connection, "injected: the sync is in doubt"));
        }
        self.log.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.log.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.log.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.log.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.log.bytes_between(from, to)
    }
}

/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

/// The three ranges, range 1's database given the ranger, range
/// `faulty`'s logging to `log`, T made on each with range 1's tag, range 1 holding the keys
/// below 1000, range 2 those below 5000 and range 3 the rest.
fn three(faulty: usize, log: &Arc<Faulty>) -> ([Database; 3], Arc<LocalRanges>) {
    let dbs: [Database; 3] = std::array::from_fn(|i| {
        let db = Database::new();
        let own: Arc<dyn Log> = if i + 1 == faulty { Arc::clone(log) as Arc<dyn Log> } else { Arc::new(MemoryLog::new()) };
        db.set_log(own).unwrap();
        db.set_lock_wait(LockWait::NoWait).unwrap();
        // A branch whose link was lost asks its anchor only as a test runs
        // the job that asks.
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db
    });
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &dbs[1]);
    ranges.hold(3, &dbs[2]);
    dbs[0].set_ranger(Some(Arc::<LocalRanges>::clone(&ranges) as Arc<dyn Ranger>)).unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let t = QualifiedName { auth: "APP".into(), ident: "T".into() };
    let tag = dbs[0].span_tag(&t).unwrap().unwrap();
    for db in &dbs[1..] {
        db.session("APP").set_span_tags(vec![(t.clone(), tag)]).unwrap();
        db.schema(SCHEMA).unwrap();
    }
    let key = |k: i128| dbs[0].span_key(&t, &[Value::Exact(Decimal::new(k, 0))]).unwrap();
    let (low, high) = (key(1000), key(5000));
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(low.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low, high: Some(high.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: high, high: None }, (2, 0))).unwrap();
    (dbs, ranges)
}

/// Verifies: [EXTENSION] RULES.md D4235, D3777. A coordinator whose commit
/// record could not be written rolls back and keeps no decision. Range 2,
/// its ABORT lost on the link, asks the anchor, is answered rolled back,
/// and rolls back too, so no range keeps a branch prepared or the row it
/// wrote, and the key is written again. Regression test (R-TEST-7): the
/// anchor kept a decision to commit its rolled back transaction, so a
/// branch asking it committed what the anchor had undone.
#[test]
fn a_coordinator_whose_commit_record_was_not_written_keeps_no_decision() {
    let log = Arc::new(Faulty::default());
    let (dbs, ranges) = three(1, &log);
    let from_two = LocalRanges::new(2);
    from_two.hold(1, &dbs[0]);
    dbs[1].set_ranger(Some(from_two as Arc<dyn Ranger>)).unwrap();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20)").unwrap();
    log.refusing.store(true, Ordering::SeqCst);
    ranges.cut_at(ABORT);
    let refused = s.commit().unwrap_err();
    log.refusing.store(false, Ordering::SeqCst);
    assert_ne!(refused.code, Code::InDoubt, "{}", refused.msg);
    drop(s);
    drop(ranges.lose_links());
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 heard no ABORT");
    dbs[1].run_due().unwrap();
    assert!(dbs.iter().all(|db| db.prepared_branches().is_empty()), "no branch stays prepared");
    // Range 2 read alone, as it was before it reached the anchor.
    dbs[1].set_ranger(None).unwrap();
    let read = dbs[1].session("APP");
    assert_eq!(rows(&read, "SELECT COUNT(*) FROM T").unwrap(), ["0"], "range 2 rolled its row back");
    drop(read.rollback());
    let again = dbs[1].session("APP");
    exec(&again, "INSERT INTO T VALUES (2000, 21)").unwrap();
    again.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D4235, D25. A coordinator whose commit
/// record was appended but failed to sync may have committed or not, so
/// it tells no branch to roll back and answers undecided until it is
/// opened again. Each other range's branch, its link lost, stays prepared
/// to ask the anchor. Regression
/// test (R-TEST-7): a sync failure was taken for a refused commit, so the
/// branches rolled back while the anchor's commit record stood and its
/// definitions were published, a table left on one range and not the
/// others.
#[test]
fn a_coordinator_whose_commit_record_failed_to_sync_tells_no_branch_to_roll_back() {
    let log = Arc::new(Faulty::default());
    let (dbs, ranges) = three(1, &log);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20), (6000, 30)").unwrap();
    log.unsyncing.store(true, Ordering::SeqCst);
    assert!(s.commit().is_err(), "the commit's sync failed");
    drop(s);
    ranges.lose_links();
    for db in &dbs[1..] {
        assert_eq!(db.prepared_branches().len(), 1, "the branch stays prepared, to ask the anchor");
    }
    let name = dbs[1].prepared_branches().remove(0).name;
    assert_eq!(dbs[0].branch_outcome(&name).unwrap(), Decision::Undecided, "the anchor's record may stand or not");
}

/// Verifies: [EXTENSION] RULES.md D4236, D3776. A branch prepared on range
/// 2 whose commit record its log refused does not end rolled back. Its
/// database takes no change, and its log, read again as recovery reads it,
/// leaves the branch prepared to ask the anchor, while range 3 committed.
/// Regression test (R-TEST-7): the branch rolled back alone, so a table
/// the transaction made stood on every range but that one.
#[test]
fn a_branch_whose_commit_record_was_refused_stays_to_be_decided() {
    let log = Arc::new(Faulty::default());
    let (dbs, _ranges) = three(2, &log);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20), (6000, 30)").unwrap();
    log.refusing.store(true, Ordering::SeqCst);
    s.commit().unwrap();
    log.refusing.store(false, Ordering::SeqCst);
    let read = dbs[2].session("APP");
    assert_eq!(rows(&read, "SELECT COUNT(*) FROM T").unwrap(), ["1"], "range 3 committed its row");
    drop(read.rollback());
    let refused = exec(&dbs[1].session("APP"), "INSERT INTO T VALUES (3000, 40)").unwrap_err();
    assert_ne!(refused, Code::Conflict, "range 2 takes no change");
    let recovered = Database::new();
    recovered.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&recovered, &mut log.read_from(Lsn(0))).unwrap();
    recovered.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(recovered.prepared_branches().len(), 1, "recovery keeps the branch to ask the anchor");
}
