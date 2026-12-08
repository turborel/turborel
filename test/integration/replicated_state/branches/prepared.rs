//! \[EXTENSION\] Branches of transactions over ranges prepared in a
//! database (RULES.md D3776, D3777). A branch prepared shows nothing until
//! it is told to commit, keeps what it read and wrote ordered against
//! every transaction until it ends, commits in the order of the global
//! timestamps among the branches beside it, and outlasts a crash and a
//! promotion, kept again with its locks.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::error::{Code, SqlState};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::span::PreparedBranch;
use turborel::span::wire::Decision;
use turborel::txn::LockWait;
use turborel::value::Value;

use crate::common::{Scratch, after_crash, exec, rows};

/// Schema APP with T (K, V) keyed by K, rows 1, 2 and 3 committed.
fn base(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    for k in 1..=3 {
        exec(&s, &format!("INSERT INTO T VALUES ({k}, {k}0)")).unwrap();
    }
    s.commit().unwrap();
}

/// A database of `base`, refusing at once a write another holds, its
/// transactions serializable.
fn database() -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    base(&db);
    db.set_lock_wait(LockWait::NoWait).unwrap();
    db.set_setting_default("TRANSACTION.ISOLATION", &Value::Char("SERIALIZABLE".into())).unwrap();
    db
}

/// T's rows as a new session reads them.
fn table(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap()
}

/// Prepares as branch `name`, at hybrid time `time`, a transaction that
/// ran `sql` in a session of `db`.
fn prepared(db: &Database, name: &str, time: u64, sql: &[&str]) {
    let s = db.session("APP");
    for statement in sql {
        exec(&s, statement).unwrap();
    }
    s.prepare_branch(name.as_bytes(), time, &[]).unwrap();
    assert_eq!(s.transaction(), None, "the session holds no transaction once its branch prepared");
}

/// Commits a transaction running `sql` in a session of `db`, its code if
/// refused, with the SQLSTATE of a refused commit.
fn committed(db: &Database, sql: &[&str]) -> Result<(), (Code, Option<SqlState>)> {
    let s = db.session("APP");
    for statement in sql {
        exec(&s, statement).map_err(|code| (code, None))?;
    }
    s.commit().map_err(|e| (e.code, e.state))
}

/// Verifies: [EXTENSION] RULES.md D3776, D3777. A branch prepared shows
/// nothing to any session, its session holding no transaction, and is
/// listed with its hybrid time; told to commit at a global timestamp, it
/// shows its changes, is listed no more, and the database names that
/// timestamp as the greatest it committed; one rolled back leaves nothing.
#[test]
fn a_branch_commits_as_its_transaction_decides() {
    let db = database();
    prepared(&db, "one", 10, &["UPDATE T SET V = 11 WHERE K = 1", "INSERT INTO T VALUES (4, 40)"]);
    assert_eq!(table(&db), ["1,10", "2,20", "3,30"]);
    assert_eq!(db.prepared_branches(), [PreparedBranch { name: b"one".to_vec(), time: 10, global: None }]);
    db.commit_branch(b"one", 12).unwrap();
    assert_eq!(table(&db), ["1,11", "2,20", "3,30", "4,40"]);
    assert_eq!(db.prepared_branches(), []);
    assert_eq!(db.greatest_global(), 12);

    prepared(&db, "two", 13, &["DELETE FROM T WHERE K = 2"]);
    db.rollback_branch(b"two").unwrap();
    assert_eq!(table(&db), ["1,11", "2,20", "3,30", "4,40"]);
    assert_eq!(db.greatest_global(), 12, "a branch rolled back names no global timestamp");
}

/// Verifies: [EXTENSION] RULES.md D3777 (a branch's name). A second
/// branch of a name prepared is refused (SQLCODE -910) and rolled back; a
/// name never prepared is refused; a branch told to commit is told again
/// in vain and is not rolled back; a session with no transaction prepares
/// one that changed nothing, which commits.
#[test]
fn a_branch_is_named_once() {
    let db = database();
    prepared(&db, "b", 5, &["UPDATE T SET V = 0 WHERE K = 1"]);
    let s = db.session("APP");
    exec(&s, "UPDATE T SET V = 0 WHERE K = 2").unwrap();
    assert_eq!(s.prepare_branch(b"b", 6, &[]).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(db.commit_branch(b"none", 7).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(db.rollback_branch(b"none").err().map(|e| e.code), Some(Code::Api));
    db.commit_branch(b"b", 7).unwrap();
    assert_eq!(db.commit_branch(b"b", 8).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(table(&db), ["1,0", "2,20", "3,30"]);
    db.session("APP").prepare_branch(b"empty", 9, &[]).unwrap();
    db.commit_branch(b"empty", 9).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3776 (rigor from prepare to decision).
/// A branch prepared that read row 1 and wrote row 2 keeps both ordered
/// against every commit until it ends. A transaction writing row 1, which
/// the branch read, is refused at commit (SQLCODE -911, SQLSTATE 40001),
/// as is one that read row 2, which the branch writes; one of rows it
/// neither read nor wrote commits. Once the branch ends, the first commits.
/// Regression test (R-TEST-7). The read set given up at prepare let two
/// branches on two ranges each write what the other read, a write skew no
/// serial order gives.
#[test]
fn a_branch_prepared_keeps_what_it_read_and_wrote() {
    let db = database();
    prepared(&db, "skew", 5, &["UPDATE T SET V = (SELECT V FROM T WHERE K = 1) + 1 WHERE K = 2"]);
    let refused = Err((Code::Conflict, Some(SqlState::SERIALIZATION_FAILURE)));
    assert_eq!(committed(&db, &["UPDATE T SET V = 99 WHERE K = 1"]), refused, "it wrote what the branch read");
    assert_eq!(committed(&db, &["UPDATE T SET V = (SELECT V FROM T WHERE K = 2) WHERE K = 3"]), refused, "it read what the branch wrote");
    assert_eq!(committed(&db, &["UPDATE T SET V = 33 WHERE K = 3"]), Ok(()), "neither read nor written by the branch");
    db.rollback_branch(b"skew").unwrap();
    assert_eq!(committed(&db, &["UPDATE T SET V = 99 WHERE K = 1"]), Ok(()));
    assert_eq!(table(&db), ["1,99", "2,20", "3,33"]);
}

/// Verifies: [EXTENSION] RULES.md D3776, D4296. The anchor of a
/// transaction over ranges that read row 1 here and wrote nothing, once
/// it commits, holds the row no more, and a transaction writing row 1
/// commits. Regression test (R-TEST-7). A commit that wrote nothing was
/// not validated again, so the anchor's place stayed prepared and every
/// later writer of what it read was refused with SQLSTATE 40001 until the
/// table closed, a hand-off of those rows among them.
#[test]
fn an_anchor_that_only_read_holds_nothing_once_it_commits() {
    let db = database();
    let s = db.session("APP");
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 1").unwrap(), ["10"]);
    s.prepare_branch(b"anchor", 5, &[2]).unwrap();
    let refused = Err((Code::Conflict, Some(SqlState::SERIALIZATION_FAILURE)));
    assert_eq!(committed(&db, &["UPDATE T SET V = 98 WHERE K = 1"]), refused, "held while prepared");
    db.commit_branch(b"anchor", 6).unwrap();
    assert_eq!(committed(&db, &["UPDATE T SET V = 99 WHERE K = 1"]), Ok(()), "let go once committed");
    assert_eq!(table(&db), ["1,99", "2,20", "3,30"]);
}

/// Verifies: [EXTENSION] RULES.md D3776. A branch preparing is refused if
/// it read what a branch prepared beside it writes, or wrote what it read,
/// and rolled back, its session holding no transaction.
#[test]
fn branches_prepared_side_by_side_are_ordered() {
    let db = database();
    prepared(&db, "first", 5, &["UPDATE T SET V = (SELECT V FROM T WHERE K = 1) WHERE K = 2"]);
    let s = db.session("APP");
    exec(&s, "UPDATE T SET V = 0 WHERE K = 1").unwrap();
    let e = s.prepare_branch(b"second", 6, &[]).unwrap_err();
    assert_eq!((e.code, e.state), (Code::Conflict, Some(SqlState::SERIALIZATION_FAILURE)));
    assert_eq!(s.transaction(), None);
    db.commit_branch(b"first", 6).unwrap();
    assert_eq!(table(&db), ["1,10", "2,10", "3,30"]);
}

/// Verifies: [EXTENSION] RULES.md D3777 (commits in global order). A
/// branch told its global timestamp waits for a branch prepared at a
/// hybrid time below it that is undecided, so no snapshot sees it
/// meanwhile; once that one is decided at an earlier global timestamp,
/// that one commits first, and then it does. One decided at a later
/// global timestamp waits for it in turn, so once its own commit returns
/// the earlier one's rows are seen. The order promised is that of the
/// commits, not of the calls returning, since the earlier one's call
/// goes on past its commit. Regression test (R-TEST-7). A branch decided
/// first committed first, so a snapshot saw a transaction over ranges
/// without one before it in the global order.
#[test]
fn branches_commit_in_global_order() {
    let db = database();
    prepared(&db, "early", 5, &["UPDATE T SET V = 15 WHERE K = 1"]);
    prepared(&db, "late", 6, &["UPDATE T SET V = 26 WHERE K = 2"]);
    let (told, done) = mpsc::channel();
    let waiting = {
        let db = db.clone();
        thread::spawn(move || {
            db.commit_branch(b"late", 8).unwrap();
            told.send(()).unwrap();
        })
    };
    assert!(done.recv_timeout(Duration::from_millis(200)).is_err(), "the later waits for the undecided one before it");
    assert_eq!(table(&db), ["1,10", "2,20", "3,30"]);
    db.commit_branch(b"early", 7).unwrap();
    done.recv_timeout(Duration::from_secs(30)).unwrap();
    waiting.join().unwrap();
    assert_eq!(table(&db), ["1,15", "2,26", "3,30"]);

    prepared(&db, "a", 9, &["UPDATE T SET V = 19 WHERE K = 1"]);
    prepared(&db, "b", 10, &["UPDATE T SET V = 20 WHERE K = 2"]);
    let (told, done) = mpsc::channel();
    let b = {
        let db = db.clone();
        thread::spawn(move || {
            db.commit_branch(b"b", 11).unwrap();
            told.send(()).unwrap();
        })
    };
    assert!(done.recv_timeout(Duration::from_millis(200)).is_err(), "b waits for a, undecided");
    db.commit_branch(b"a", 12).unwrap();
    assert_eq!(table(&db), ["1,19", "2,20", "3,30"], "a, decided later in the global order, commits after b");
    done.recv_timeout(Duration::from_secs(30)).unwrap();
    b.join().unwrap();
    assert_eq!(db.greatest_global(), 12);
}

/// Verifies: [EXTENSION] RULES.md D3776 (a branch kept again). A database
/// crashed with a branch prepared and opened again from its files holds
/// it prepared, with its hybrid time, its changes unseen and its rows
/// still held, so a write of one is refused; told to commit, it shows
/// them, and a crash after keeps them. One rolled back after a crash
/// leaves nothing, and is kept again by no later crash.
#[test]
fn a_branch_prepared_outlasts_a_crash() {
    let scratch = Scratch::new("branch-crash");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db.set_lock_wait(LockWait::NoWait).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    prepared(&crashed, "kept", 21, &["UPDATE T SET V = 12 WHERE K = 1", "INSERT INTO T VALUES (5, 50)", "DELETE FROM T WHERE K = 3"]);
    prepared(&crashed, "dropped", 22, &["UPDATE T SET V = 22 WHERE K = 2"]);
    let db = open();
    let listed: Vec<(Vec<u8>, u64)> = db.prepared_branches().into_iter().map(|b| (b.name, b.time)).collect();
    assert_eq!(listed, [(b"dropped".to_vec(), 22), (b"kept".to_vec(), 21)]);
    assert_eq!(table(&db), ["1,10", "2,20", "3,30"]);
    assert_eq!(committed(&db, &["UPDATE T SET V = 0 WHERE K = 1"]), Err((Code::Conflict, None)), "its row still held");
    // One prepared at an earlier hybrid time ends first, as a commit at
    // a global timestamp past it waits for it (RULES.md D3777).
    db.rollback_branch(b"dropped").unwrap();
    db.commit_branch(b"kept", 23).unwrap();
    assert_eq!(table(&db), ["1,12", "2,20", "5,50"]);
    let again = open();
    assert!(again.prepared_branches().is_empty(), "nothing kept again twice");
    assert_eq!(table(&again), ["1,12", "2,20", "5,50"]);
    assert_eq!(again.greatest_global(), 23, "read back from the log");
    drop((crashed, db));
}

/// Verifies: [EXTENSION] RULES.md D3777 (presumed abort). An anchor's
/// branch committed keeps its transaction's decision for its other
/// ranges, 2 and 3, through a crash and a checkpoint, answering each that
/// asks committed at its global timestamp. Once both learned it, the
/// anchor lets it go, and a crash later answers rolled back, as of any
/// transaction it keeps no decision of. An anchor's branch prepared and
/// undecided at a crash is not kept again, its coordinator gone, and is
/// answered rolled back.
#[test]
fn an_anchor_keeps_its_decision_until_every_range_learned_it() {
    let scratch = Scratch::new("branch-anchor");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    let s = crashed.session("APP");
    exec(&s, "UPDATE T SET V = 11 WHERE K = 1").unwrap();
    s.prepare_branch(b"decided", 41, &[2, 3]).unwrap();
    crashed.commit_branch(b"decided", 42).unwrap();
    exec(&s, "UPDATE T SET V = 22 WHERE K = 2").unwrap();
    s.prepare_branch(b"undecided", 43, &[2]).unwrap();
    let db = open();
    assert!(db.prepared_branches().is_empty(), "an anchor's branch undecided is not kept again");
    assert_eq!(table(&db), ["1,11", "2,20", "3,30"]);
    assert_eq!(db.branch_outcome(b"undecided").unwrap(), Decision::Aborted);
    assert_eq!(db.branch_outcome(b"decided").unwrap(), Decision::Committed(42));
    db.branch_learned(b"decided", 2).unwrap();
    db.checkpoint().unwrap();
    let again = open();
    assert_eq!(again.branch_outcome(b"decided").unwrap(), Decision::Committed(42), "asked again, as before");
    again.branch_learned(b"decided", 3).unwrap();
    // The end record is not synced, as presumed abort lets it be, so a
    // commit after it makes it durable.
    committed(&again, &["UPDATE T SET V = 33 WHERE K = 3"]).unwrap();
    let last = open();
    assert_eq!(last.branch_outcome(b"decided").unwrap(), Decision::Aborted, "let go");
    drop((crashed, db, again));
}

/// Verifies: [EXTENSION] RULES.md D3776, D57 (a branch kept again by a
/// promotion). A standby promoted holds prepared the branch its primary
/// prepared, its records ending no transaction, while it ends every other
/// transaction left open; told to commit, the branch shows its changes.
#[test]
fn a_promoted_standby_keeps_a_branch_prepared() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    base(&primary);
    prepared(&primary, "moved", 31, &["UPDATE T SET V = 13 WHERE K = 1"]);
    let open = primary.session("APP");
    exec(&open, "UPDATE T SET V = 0 WHERE K = 3").unwrap();
    primary.write_held().unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    let listed: Vec<Vec<u8>> = standby.prepared_branches().into_iter().map(|b| b.name).collect();
    assert_eq!(listed, [b"moved".to_vec()]);
    assert_eq!(table(&standby), ["1,10", "2,20", "3,30"]);
    standby.commit_branch(b"moved", 32).unwrap();
    assert_eq!(table(&standby), ["1,13", "2,20", "3,30"]);
}

/// Verifies: [EXTENSION] RULES.md D4304, D3114, D57. A standby that
/// replayed its primary's log only through a branch's prepare record, the
/// abort record after it committed but not yet applied, and then replays
/// the rest before it is promoted, as a writer catches up through its
/// claim (`server/src/cluster/follow.rs`), keeps no branch, so no
/// promotion keeps one again whose abort stands in the log. Promoted at
/// once instead, it keeps the branch, as promotion keeps what was
/// replayed and reads no more, which is why every writer catches up
/// first.
#[test]
fn a_standby_promoted_after_its_catch_up_keeps_no_branch_rolled_back() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    base(&primary);
    prepared(&primary, "undone", 81, &["UPDATE T SET V = 18 WHERE K = 1"]);
    let prepared_through = log.end();
    primary.rollback_branch(b"undone").unwrap();
    let records = || log.read_from(Lsn(0)).filter(|r| r.as_ref().is_ok_and(|(at, _)| *at < prepared_through));
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut records()).unwrap();
    Standby::replay(&standby, &mut log.read_from(prepared_through)).unwrap();
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(standby.prepared_branches().len(), 0, "the abort replayed ends it");
    assert_eq!(table(&standby), ["1,10", "2,20", "3,30"]);
    let early = Database::new();
    early.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&early, &mut records()).unwrap();
    early.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(early.prepared_branches().len(), 1, "promoted before its catch-up, it keeps what it replayed");
}

/// Verifies: [EXTENSION] RULES.md D4237, D3777. An anchor keeps its
/// decision while a branch asks it, and lets it go only once that branch
/// says it committed. Regression test (R-TEST-7): asking learned the
/// decision, so a branch whose commit then failed, its range opened
/// again, asked once more and was answered rolled back, its rows lost
/// while every other range committed.
#[test]
fn an_anchor_keeps_its_decision_until_the_branch_asking_has_committed() {
    let db = database();
    let s = db.session("APP");
    exec(&s, "UPDATE T SET V = 11 WHERE K = 1").unwrap();
    s.prepare_branch(b"asked", 51, &[2]).unwrap();
    db.commit_branch(b"asked", 52).unwrap();
    assert_eq!(db.branch_outcome(b"asked").unwrap(), Decision::Committed(52));
    assert_eq!(db.branch_outcome(b"asked").unwrap(), Decision::Committed(52), "asked again, as its commit failed");
    db.branch_learned(b"asked", 2).unwrap();
    assert_eq!(db.branch_outcome(b"asked").unwrap(), Decision::Aborted, "let go once it committed");
}

/// Verifies: [EXTENSION] RULES.md D4238, D3777. An anchor's branch that
/// wrote no row of its own range commits with a commit record, so its
/// decision outlasts a crash and a branch asking after is answered
/// committed. Regression test (R-TEST-7): its commit wrote no record, as a
/// transaction that only read writes none, so the decision lived in memory
/// alone and an anchor opened again answered rolled back, a committed
/// transaction's rows on its other ranges then undone.
#[test]
fn an_anchor_that_wrote_no_row_keeps_its_decision_through_a_crash() {
    let scratch = Scratch::new("branch-anchor-read");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    let s = crashed.session("APP");
    rows(&s, "SELECT V FROM T WHERE K = 1").unwrap();
    s.prepare_branch(b"reader", 61, &[2]).unwrap();
    crashed.commit_branch(b"reader", 62).unwrap();
    // A commit after it makes its record durable, as the end record's is.
    committed(&crashed, &["UPDATE T SET V = 13 WHERE K = 3"]).unwrap();
    let db = open();
    assert_eq!(db.branch_outcome(b"reader").unwrap(), Decision::Committed(62));
    drop(crashed);
}

/// Verifies: [EXTENSION] RULES.md D4302, D3777. A branch that only read
/// ends committed with a commit record after its prepare record, so the
/// database opened again keeps it prepared no more and reads its global
/// timestamp back from the log. Regression test (R-TEST-7): it rolled
/// back with no commit record and called itself committed, so a range
/// promoted from its log kept it prepared, asked the anchor that had let
/// the decision go, and rolled back a transaction every other range
/// committed.
#[test]
fn a_branch_that_only_read_ends_with_a_commit_record() {
    let scratch = Scratch::new("branch-read");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    let s = crashed.session("APP");
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 1").unwrap(), ["10"]);
    s.prepare_branch(b"reader", 71, &[]).unwrap();
    crashed.commit_branch(b"reader", 72).unwrap();
    let db = open();
    assert_eq!(db.prepared_branches().len(), 0, "its end is in the log");
    assert_eq!(db.greatest_global(), 72, "read back from the log");
    drop(crashed);
}

/// A transaction's name, anchor range 1 and the anchor's clock reading
/// `reading`, as an anchor names it (RULES.md D3773).
fn named(reading: u64) -> Vec<u8> {
    [1u64.to_be_bytes(), reading.to_be_bytes()].concat()
}

/// Commits in a thread of its own the anchor's branch `name` at `global`,
/// its code if refused, sent once it returns.
fn anchor_commits(db: &Database, name: Vec<u8>, global: u64) -> mpsc::Receiver<Result<(), (Code, Option<SqlState>)>> {
    let (told, done) = mpsc::channel();
    let db = db.clone();
    thread::spawn(move || told.send(db.commit_branch(&name, global).map_err(|e| (e.code, e.state))).unwrap());
    done
}

/// Verifies: [EXTENSION] RULES.md D4297. An anchor's branch, whose commit
/// is its transaction's decision, finding a branch before it in the global
/// order undecided, rolls its transaction back under NOWAIT rather than
/// wait, even for a younger one, as nothing on a program's one thread
/// would decide the other. With
/// LOCKS.WAIT WAIT, it waits for a younger transaction and commits once
/// that one is decided, and rolls back rather than wait for an older one.
/// Regression test (R-TEST-7). An anchor waited for an undecided branch
/// while holding its own decision back, so two anchors could each wait
/// for the other's branch, and a sweep driving every session from one
/// thread hung.
#[test]
fn an_anchor_waits_for_no_older_transaction_undecided() {
    let refused = Err((Code::Conflict, Some(SqlState::SERIALIZATION_FAILURE)));
    let db = database();
    // A younger transaction's branch, which an older anchor would wait for
    // but under NOWAIT.
    let younger = [2u64.to_be_bytes(), 9u64.to_be_bytes()].concat();
    let early = db.session("APP");
    exec(&early, "UPDATE T SET V = 15 WHERE K = 1").unwrap();
    early.prepare_branch(&younger, 5, &[]).unwrap();
    let s = db.session("APP");
    exec(&s, "UPDATE T SET V = 26 WHERE K = 2").unwrap();
    s.prepare_branch(&named(6), 6, &[2]).unwrap();
    let done = anchor_commits(&db, named(6), 8);
    assert_eq!(done.recv_timeout(Duration::from_secs(10)).unwrap(), refused, "NOWAIT rolls back at once");
    assert_eq!(db.prepared_branches().len(), 1, "the anchor's branch rolled back");
    db.commit_branch(&younger, 7).unwrap();
    assert_eq!(table(&db), ["1,15", "2,20", "3,30"]);

    db.set_lock_wait(LockWait::Wait).unwrap();
    for (undecided, anchor, at) in [(20, 10, 30), (11, 21, 50)] {
        let other = db.session("APP");
        exec(&other, "UPDATE T SET V = V + 1 WHERE K = 1").unwrap();
        other.prepare_branch(&[2u64.to_be_bytes(), u64::to_be_bytes(undecided)].concat(), at, &[]).unwrap();
        let s = db.session("APP");
        exec(&s, "UPDATE T SET V = V + 1 WHERE K = 2").unwrap();
        s.prepare_branch(&named(anchor), at + 1, &[2]).unwrap();
        let done = anchor_commits(&db, named(anchor), at + 10);
        let decided = || db.commit_branch(&[2u64.to_be_bytes(), u64::to_be_bytes(undecided)].concat(), at + 2).unwrap();
        if anchor < undecided {
            assert!(done.recv_timeout(Duration::from_millis(200)).is_err(), "the older anchor waits for a younger one");
            decided();
            assert_eq!(done.recv_timeout(Duration::from_secs(30)).unwrap(), Ok(()));
        } else {
            assert_eq!(done.recv_timeout(Duration::from_secs(30)).unwrap(), refused, "the younger rolls back");
            decided();
        }
    }
    assert_eq!(table(&db), ["1,17", "2,21", "3,30"]);
}
