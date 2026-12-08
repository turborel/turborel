//! \[EXTENSION\] A coordinator whose commit record could not be written
//! (RULES.md D4235). Three ranges are databases of this process, range
//! 1's the coordinator's, as in `unsynced.rs`, range 1 logging to a log
//! that refuses to append a commit record while it is told to, as a log
//! whose members are down does, or to sync one. The anchor's commit
//! refused is rolled back, so it keeps no decision, and every branch
//! rolls back, one whose ABORT was lost once it asks. One appended but
//! not synced may stand, so it keeps its decision and tells no branch to
//! roll back. A branch prepared on
//! another range whose own commit record is refused stays to be decided,
//! its database taking no change until it is opened again. So does a
//! branch told to roll back whose abort record is refused, its locks
//! held, so no later transaction prepares over what it holds while the
//! log holds it prepared. An anchor whose abort record is refused too
//! holds its branch the same way, and one whose commit record's append
//! was answered in doubt tells no branch to roll back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, Standby};
use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::span::wire::{self, Decision, Message};
use turborel::span::{Bounds, Interval, Ranger, TxnState};
use turborel::threads::JobPolicy;
use turborel::txn::LockWait;
use turborel::value::types::TypeRegistry;
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::{exec, rows};

/// The kind byte of a commit record, after the version byte.
const COMMIT: u8 = 4;
/// The kind byte of an abort record.
const ABORT: u8 = 5;
/// The kind byte of a prepare record.
const PREPARED: u8 = 37;

/// A log in memory that refuses to append a commit record while
/// `refusing` is set, and fails every sync once a commit record was
/// appended while `unsyncing` is, so a prepare record before it syncs.
#[derive(Default)]
struct Faulty {
    log: MemoryLog,
    refusing: AtomicBool,
    unsyncing: AtomicBool,
    failing: AtomicBool,
    aborts_refused: AtomicBool,
    prepare_in_doubt: AtomicBool,
    /// While set, a sync after a commit record was appended waits for a
    /// word on the channel, as a sync answered late does.
    held_sync: Mutex<Option<mpsc::Receiver<()>>>,
    committed: AtomicBool,
    /// While set, a commit record is appended and its append answered in
    /// doubt, as a replica's log answers a write that may have stood.
    commit_in_doubt: AtomicBool,
}

impl Log for Faulty {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        if self.prepare_in_doubt.load(Ordering::SeqCst) && record.get(1) == Some(&PREPARED) {
            self.log.append(record)?;
            return Err(SqlError::new(Code::InDoubt, "injected: the append was answered in doubt"));
        }
        if self.commit_in_doubt.load(Ordering::SeqCst) && record.get(1) == Some(&COMMIT) {
            self.log.append(record)?;
            return Err(SqlError::new(Code::InDoubt, "injected: the append was answered in doubt"));
        }
        if self.aborts_refused.load(Ordering::SeqCst) && record.get(1) == Some(&ABORT) {
            return Err(SqlError::new(Code::Connection, "injected: the member is down"));
        }
        if self.refusing.load(Ordering::SeqCst) && record.get(1) == Some(&COMMIT) {
            return Err(SqlError::new(Code::Connection, "injected: the member is down"));
        }
        if record.get(1) == Some(&COMMIT) {
            self.committed.store(true, Ordering::SeqCst);
        }
        if self.unsyncing.load(Ordering::SeqCst) && record.get(1) == Some(&COMMIT) {
            self.failing.store(true, Ordering::SeqCst);
        }
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        if self.committed.load(Ordering::SeqCst) {
            let held = self.held_sync.lock().unwrap().take();
            if let Some(word) = held {
                word.recv().unwrap();
            }
        }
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
    ranges.cut_at(wire::ABORT);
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

/// Verifies: [EXTENSION] RULES.md D4304, D4235, D3777. An anchor whose
/// commit record its log refused, and then its abort record, holds its
/// branch in doubt, while every other branch is told it rolled back and
/// forgets it. Opened again, the anchor finds a prepare record and no
/// commit record, so it keeps no branch, asks no range, itself included,
/// and answers rolled back, as presumed abort reads the log [Mohan,
/// Lindsay and Obermarck, ACM TODS 11(4), 1986]. Regression test
/// (R-TEST-7): its rollback ended the branch and let its locks go before
/// its abort record was in the log.
#[test]
fn an_anchor_whose_commit_was_refused_ends_rolled_back_on_every_range_once_opened_again() {
    let log = Arc::new(Faulty::default());
    let (dbs, _ranges) = three(1, &log);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20), (6000, 30)").unwrap();
    log.refusing.store(true, Ordering::SeqCst);
    log.aborts_refused.store(true, Ordering::SeqCst);
    assert_eq!(s.commit().map_err(|e| e.code), Err(Code::InDoubt), "its abort is not in the log");
    drop(s);
    let held = dbs[0].prepared_branches();
    assert_eq!(held.len(), 1, "the anchor holds its branch until it is opened again");
    let name = held[0].name.clone();
    let shown = dbs[0].transactions_over_ranges();
    assert!(shown.iter().all(|t| t.state != TxnState::RolledBack), "it is shown rolled back nowhere: {shown:?}");
    for db in &dbs[1..] {
        assert!(db.prepared_branches().is_empty(), "each other branch was told it rolled back");
        let read = db.session("APP");
        assert_eq!(rows(&read, "SELECT COUNT(*) FROM T").unwrap(), ["0"]);
        drop(read.rollback());
    }
    let recovered = Database::new();
    recovered.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&recovered, &mut log.read_from(Lsn(0))).unwrap();
    recovered.promote(Arc::new(MemoryLog::new())).unwrap();
    assert!(recovered.prepared_branches().is_empty(), "the anchor keeps no branch of its own");
    assert_eq!(recovered.branch_outcome(&name).unwrap(), Decision::Aborted);
    let read = recovered.session("APP");
    assert_eq!(rows(&read, "SELECT COUNT(*) FROM T").unwrap(), ["0"], "range 1 rolled its row back");
}

/// Verifies: [EXTENSION] RULES.md D4304, D3401. An anchor whose commit
/// record's append was answered in doubt, the record standing in the log,
/// tells no branch it rolled back, and holds its branch undecided. Opened
/// again, its log holds the decision, so it answers committed and every
/// other branch, still prepared, commits as it asks. Regression test
/// (R-TEST-7): the anchor read the append as refused and told every
/// branch to roll back, while its recovery committed the transaction.
#[test]
fn an_anchor_whose_commit_record_may_stand_tells_no_branch_to_roll_back() {
    let log = Arc::new(Faulty::default());
    let (dbs, _ranges) = three(1, &log);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20), (6000, 30)").unwrap();
    log.commit_in_doubt.store(true, Ordering::SeqCst);
    assert_eq!(s.commit().map_err(|e| e.code), Err(Code::InDoubt), "its record may stand");
    drop(s);
    for db in &dbs[1..] {
        assert_eq!(db.prepared_branches().len(), 1, "no branch was told to roll back");
    }
    let name = dbs[1].prepared_branches().remove(0).name;
    assert_eq!(dbs[0].branch_outcome(&name).unwrap(), Decision::Undecided);
    let recovered = Database::new();
    recovered.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&recovered, &mut log.read_from(Lsn(0))).unwrap();
    recovered.promote(Arc::new(MemoryLog::new())).unwrap();
    assert!(matches!(recovered.branch_outcome(&name).unwrap(), Decision::Committed(_)), "its log holds the decision");
}

/// Verifies: [EXTENSION] RULES.md D4304, D4251. A fellow asking PREPARED?
/// of the anchor's range while the anchor's commit record is appended but
/// not yet synced is answered not yet decided, and the commit then ends.
/// Regression test (R-TEST-7): the anchor's branch, given its global
/// timestamp as it decided, answered committed before its record was
/// durable, though a failed sync could leave the transaction presumed
/// aborted.
#[test]
fn an_anchor_answers_a_fellow_undecided_until_its_commit_record_is_durable() {
    let log = Arc::new(Faulty::default());
    let (dbs, _ranges) = three(1, &log);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20)").unwrap();
    let (word, waiting) = mpsc::channel();
    *log.held_sync.lock().unwrap() = Some(waiting);
    let (watched, fellow) = (Arc::clone(&log), dbs[1].clone());
    let anchor = dbs[0].clone();
    let asking = thread::spawn(move || {
        while !watched.committed.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        let name = fellow.prepared_branches().remove(0).name;
        let asker = LocalRanges::new(2);
        asker.hold(1, &anchor);
        let link = asker.open(1).unwrap();
        link.send(Message::AskPrepared(name, 2).encode()).unwrap();
        let answered = link.recv(Duration::from_secs(30));
        word.send(()).unwrap();
        Message::decode(&answered.unwrap().expect("an answer"), &TypeRegistry::default()).unwrap()
    });
    s.commit().unwrap();
    let answer = asking.join().unwrap();
    assert!(matches!(answer, Message::Decided(Decision::Undecided)), "its record is not yet durable: {answer:?}");
}

/// Verifies: [EXTENSION] RULES.md D4235, D25. A coordinator whose commit
/// record was appended but failed to sync may have committed or not, so
/// it tells no branch to roll back and answers undecided until it is
/// opened again, holding its own branch in doubt. Each other range's
/// branch, its link lost, stays prepared to ask the anchor. Regression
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
    let held: Vec<Vec<u8>> = dbs[0].prepared_branches().into_iter().map(|b| b.name).collect();
    assert_eq!(held, [name], "the anchor holds its own branch in doubt, not ended");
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
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 holds its branch in doubt");
    let shown = dbs[1].transactions_over_ranges();
    assert!(shown.iter().all(|t| t.state != TxnState::RolledBack), "range 2 shows none rolled back: {shown:?}");
    let refused = exec(&dbs[1].session("APP"), "INSERT INTO T VALUES (3000, 40)").unwrap_err();
    assert_ne!(refused, Code::Conflict, "range 2 takes no change");
    let recovered = Database::new();
    recovered.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&recovered, &mut log.read_from(Lsn(0))).unwrap();
    recovered.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(recovered.prepared_branches().len(), 1, "recovery keeps the branch to ask the anchor");
}

/// Verifies: [EXTENSION] RULES.md D4304, D3777. A branch prepared and
/// told to roll back whose abort record the log refuses stays prepared,
/// its row still held, and its rollback is answered in doubt. A later
/// transaction writing that row is refused, and the database takes no
/// change, so no second branch prepares over it while the log holds the
/// first prepared. Regression test (R-TEST-7): the rollback let the row go
/// before its abort record was in the log, a later CREATE TABLE prepared
/// over the same name, and every opening after kept the first again and
/// was refused the second.
#[test]
fn a_branch_whose_abort_record_was_refused_keeps_what_it_holds() {
    let log = Arc::new(Faulty::default());
    let db = Database::new();
    db.set_log(Arc::<Faulty>::clone(&log) as Arc<dyn Log>).unwrap();
    db.schema(SCHEMA).unwrap();
    db.set_lock_wait(LockWait::NoWait).unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    s.commit().unwrap();
    exec(&s, "UPDATE T SET V = 11 WHERE K = 1").unwrap();
    s.prepare_branch(b"first", 5, &[]).unwrap();
    log.aborts_refused.store(true, Ordering::SeqCst);
    let refused = db.rollback_branch(b"first").map_err(|e| e.code);
    assert_eq!(refused, Err(Code::InDoubt), "its abort is not in the log");
    let listed: Vec<Vec<u8>> = db.prepared_branches().into_iter().map(|b| b.name).collect();
    assert_eq!(listed, [b"first".to_vec()], "it stays prepared");
    let shown = db.transactions_over_ranges();
    assert!(shown.iter().all(|t| t.state != TxnState::RolledBack), "it is shown rolled back nowhere: {shown:?}");
    let again = db.rollback_branch(b"first").map_err(|e| e.code);
    assert_eq!(again, Err(Code::InDoubt), "asked again while changes are stopped, it stays prepared");
    let later = db.session("APP");
    let wrote = exec(&later, "UPDATE T SET V = 12 WHERE K = 1").and_then(|_| later.prepare_branch(b"second", 6, &[]).map_err(|e| e.code));
    assert!(wrote.is_err(), "no later branch prepares over its row");
    assert_eq!(db.prepared_branches().len(), 1);
    let recovered = Database::new();
    recovered.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&recovered, &mut log.read_from(Lsn(0))).unwrap();
    recovered.promote(Arc::new(MemoryLog::new())).unwrap();
    let kept: Vec<Vec<u8>> = recovered.prepared_branches().into_iter().map(|b| b.name).collect();
    assert_eq!(kept, [b"first".to_vec()], "an opening keeps it again to ask the anchor");
}

/// Verifies: [EXTENSION] RULES.md D4304, D441. A branch prepared and told
/// to commit keeps what it holds until its commit record is synced, so a
/// later definition of its table is refused while the sync is under way,
/// and a later writer of its row goes on once it is done. A writer of the
/// row is told a conflict only once the commit it met is durable (D441),
/// so the definition, refused at the table's lock, is the one that shows
/// the lock held during the sync. Regression test (R-TEST-7): its locks
/// went before the sync, as a transaction's do, so a later transaction
/// could prepare over its row while the log still held the branch
/// prepared.
#[test]
fn a_branch_committing_keeps_what_it_holds_until_its_record_is_durable() {
    let log = Arc::new(Faulty::default());
    let db = Database::new();
    db.set_log(Arc::<Faulty>::clone(&log) as Arc<dyn Log>).unwrap();
    db.schema(SCHEMA).unwrap();
    db.set_lock_wait(LockWait::NoWait).unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    s.commit().unwrap();
    exec(&s, "UPDATE T SET V = 11 WHERE K = 1").unwrap();
    s.prepare_branch(b"first", 5, &[]).unwrap();
    let (word, waiting) = mpsc::channel();
    *log.held_sync.lock().unwrap() = Some(waiting);
    log.committed.store(false, Ordering::SeqCst);
    let committing = db.clone();
    let commit = thread::spawn(move || committing.commit_branch(b"first", 7).map_err(|e| e.code));
    while !log.committed.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(50));
    // Asked on a thread of its own, as a definition the lock let through
    // waits for the sync before it answers.
    let (told, defined) = mpsc::channel();
    let defining = db.clone();
    let definition = thread::spawn(move || {
        let later = defining.session("APP");
        let answer = exec(&later, "ALTER TABLE T ADD COLUMN W INTEGER").map(|_| ());
        drop(later.rollback());
        told.send(answer).unwrap();
    });
    let answer = defined.recv_timeout(Duration::from_secs(10));
    word.send(()).unwrap();
    assert_eq!(answer, Ok(Err(Code::Conflict)), "held while its sync is under way");
    definition.join().unwrap();
    assert_eq!(commit.join().unwrap(), Ok(()));
    let later = db.session("APP");
    exec(&later, "UPDATE T SET V = 12 WHERE K = 1").unwrap();
    later.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D4304, D3822, D3401. A branch whose
/// prepare record's append was answered in doubt, the record standing in
/// the log, is held, and the database takes no change. Told to roll back
/// it appends no abort record, so it stays prepared, its rollback answered
/// in doubt, and an opening keeps it again to ask the anchor. Regression
/// test (R-TEST-7): its rollback, writing no abort as one answered in
/// doubt writes none, ended it and let its locks go while its prepare
/// record stood.
#[test]
fn a_branch_whose_prepare_was_answered_in_doubt_stays_prepared_when_rolled_back() {
    let log = Arc::new(Faulty::default());
    let db = Database::new();
    db.set_log(Arc::<Faulty>::clone(&log) as Arc<dyn Log>).unwrap();
    db.schema(SCHEMA).unwrap();
    db.set_lock_wait(LockWait::NoWait).unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    s.commit().unwrap();
    exec(&s, "UPDATE T SET V = 11 WHERE K = 1").unwrap();
    log.prepare_in_doubt.store(true, Ordering::SeqCst);
    assert!(s.prepare_branch(b"doubted", 5, &[]).is_err(), "its prepare is in doubt");
    log.prepare_in_doubt.store(false, Ordering::SeqCst);
    assert_eq!(db.prepared_branches().len(), 1, "held, as its record may stand");
    assert_eq!(db.rollback_branch(b"doubted").map_err(|e| e.code), Err(Code::InDoubt));
    assert_eq!(db.prepared_branches().len(), 1, "still prepared");
    let recovered = Database::new();
    recovered.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&recovered, &mut log.read_from(Lsn(0))).unwrap();
    recovered.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(recovered.prepared_branches().len(), 1, "an opening keeps it again to ask the anchor");
}
