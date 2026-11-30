//! \[DESIGN\] A statement whose completion is told only as its transaction
//! ends (RULES.md D850, D441). It leaves the row it wrote over a commit
//! not yet durable at once, with no wait for that commit's sync, and the
//! end of its transaction tells nothing before that commit is durable, or
//! tells SQLCODE -922 when its sync fails.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use turborel::db::{Database, Session};
use turborel::error::Code;
use turborel::log::Log;
use turborel::txn::LockWait;

use crate::common::held_log::HeldLog;
use crate::common::{exec, rows};

/// How long a statement told at the end is given to return while the
/// commit it wrote over waits for its sync. It waits for nothing, so one
/// not back by then waits for that sync, which never comes while held.
const TOLD_WITHIN: Duration = Duration::from_secs(10);

/// A database whose log holds its syncs back from now, with `T (K, V)`
/// holding row 1 of V 10; a session of it whose open transaction has
/// changed that row, its commit to come; and a READ COMMITTED session
/// whose completions are told at the end.
fn database() -> (Database, Arc<HeldLog>, Session, Session) {
    let db = Database::new();
    let log = Arc::new(HeldLog::default());
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    db.set_lock_wait(LockWait::Wait).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let first = db.session("A");
    first.run("INSERT INTO T VALUES (1, 10)").unwrap();
    first.commit().unwrap();
    first.run("UPDATE T SET V = 11 WHERE K = 1").unwrap();
    let second = db.session("A");
    second.run("SET TRANSACTION ISOLATION LEVEL READ COMMITTED").unwrap();
    second.tell_at_end(true);
    log.hold();
    (db, log, first, second)
}

/// The first session's commit, on a thread of its own, its sync begun and
/// held; and the second session, once its update of row 1 over that
/// commit has returned, which it must while the sync is held.
fn written_over(log: &HeldLog, first: Session, second: Session) -> (JoinHandle<Result<(), Code>>, Session) {
    let committing = thread::spawn(move || first.commit().map_err(|e| e.code));
    log.until_syncing(1);
    let (told, heard) = channel();
    let writing = thread::spawn(move || {
        told.send(exec(&second, "UPDATE T SET V = V + 1 WHERE K = 1").map(drop)).unwrap();
        second
    });
    let wrote = heard.recv_timeout(TOLD_WITHIN);
    assert_eq!(wrote, Ok(Ok(())), "the statement returned while the commit it wrote over was not durable");
    (committing, writing.join().unwrap())
}

/// Verifies: [DESIGN] RULES.md D850, D441. A writer over a commit whose
/// sync is under way, its completion told at the end, returns while that
/// sync is held; its commit does not return before that commit is durable,
/// and both changes hold.
#[test]
fn a_completion_told_at_the_end_does_not_wait_for_the_sync() {
    let (db, log, first, second) = database();
    let (committing, second) = written_over(&log, first, second);
    let ending = thread::spawn(move || second.commit().map_err(|e| e.code));
    assert!(!committing.is_finished() && !ending.is_finished(), "no commit returns while the sync is held");
    log.release();
    assert_eq!(committing.join().unwrap(), Ok(()));
    assert_eq!(ending.join().unwrap(), Ok(()));
    assert_eq!(rows(&db.session("A"), "SELECT V FROM T").unwrap(), ["12"]);
}

/// Verifies: [DESIGN] RULES.md D850, D441. When the sync of a commit a
/// writer wrote over fails, the writer's end is in doubt, SQLCODE -922,
/// whether it commits or rolls back, though its statement was told at
/// once; a snapshot then sees neither change.
#[test]
fn an_end_resting_on_a_failed_sync_is_in_doubt() {
    for commit in [true, false] {
        let (db, log, first, second) = database();
        log.failing.store(true, Ordering::SeqCst);
        let (committing, second) = written_over(&log, first, second);
        log.release();
        let ended = if commit { second.commit() } else { second.rollback() }.map_err(|e| e.code);
        assert_eq!(committing.join().unwrap(), Err(Code::InDoubt));
        assert_eq!(ended, Err(Code::InDoubt), "commit {commit}");
        assert_eq!(rows(&db.session("A"), "SELECT V FROM T").unwrap(), ["10"], "commit {commit}");
    }
}
