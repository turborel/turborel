//! Unit tests of the outcomes job's asking of the ranges a decision kept
//! here awaits, of the anchor's answer while it is not open, and of the
//! job's commits in the global order (`outcome.rs`, RULES.md D4299, D4300,
//! D4303).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::db::Database;
use crate::error::{Code, Result, SqlError};
use crate::span::wire::{Decision, Message};
use crate::span::{BranchLink, Ranger};
use crate::threads::JobPolicy;
use crate::txn::Held;

/// The least and most waits between rounds.
const WAITS: (Duration, Duration) = (Duration::from_millis(1), Duration::from_millis(64));

/// A ranger of range 1 that reaches no other range.
#[derive(Default)]
struct Unreached(AtomicU64);

impl Ranger for Unreached {
    fn own(&self) -> u64 {
        1
    }

    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>> {
        Err(SqlError::new(Code::Connection, format!("range {range} cannot be reached")))
    }

    fn now(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel)
    }

    fn saw(&self, at: u64) {
        self.0.fetch_max(at, Ordering::AcqRel);
    }

    fn outcome_waits(&self) -> (Duration, Duration) {
        WAITS
    }
}

/// Verifies: [EXTENSION] RULES.md D4299. A decision kept here awaiting
/// range 2, with no branch prepared, leaves the outcomes job asking to run
/// again after a wait within the ranger's bounds while range 2 has not
/// said it learned it, and idle once it has. Regression test (R-TEST-7).
/// A job that went idle with a decision still awaited would keep it for
/// good, as the seed sweep's stand-in for the job's thread once did.
#[test]
fn the_outcomes_job_runs_again_while_a_decision_kept_is_awaited() {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_ranger(Some(Arc::new(Unreached::default()))).unwrap();
    let name = [1u64.to_be_bytes(), 7u64.to_be_bytes()].concat();
    db.snapshot().unwrap().tx.branches.decide(&name, 9, &[2]);
    assert_eq!(db.prepared_branches().len(), 0);
    let again = db.ask_outcomes().unwrap();
    assert!(again.is_some_and(|wait| (WAITS.0..=WAITS.1).contains(&wait)), "the job runs again: {again:?}");
    db.snapshot().unwrap().tx.branches.learned(&name, 2);
    assert_eq!(db.ask_outcomes().unwrap(), None, "the job is idle once every range learned it");
}

/// Verifies: [EXTENSION] RULES.md D4300. An anchor that keeps no decision
/// of a transaction, is not committing it and holds no branch of it
/// answers that it rolled back while it stands open, and not yet decided
/// while it is held, as one following its log or opened again has yet to
/// keep its decisions again. Regression test (R-TEST-7). An anchor opened
/// again in place answered rolled back from its state before its log was
/// read, and a branch rolled back a transaction every other range
/// committed.
#[test]
fn an_anchor_not_open_answers_no_rollback() {
    let db = Database::new();
    let name = [1u64.to_be_bytes(), 7u64.to_be_bytes()].concat();
    assert_eq!(db.branch_outcome(&name).unwrap(), Decision::Aborted, "open, it keeps no decision");
    db.snapshot().unwrap().tx.hold(Some(Held::Following));
    assert_eq!(db.branch_outcome(&name).unwrap(), Decision::Undecided, "held, it answers no rollback");
    db.snapshot().unwrap().tx.hold(None);
    assert_eq!(db.branch_outcome(&name).unwrap(), Decision::Aborted, "open again");
}

/// The global timestamp the anchors tell.
const GLOBAL: u64 = 10;

/// A ranger of range 1 that reaches the anchors `reached`, each answering
/// its transaction committed at `GLOBAL`.
#[derive(Default)]
struct Anchors(Mutex<BTreeSet<u64>>);

/// A link to an anchor, answering once that its transaction committed.
#[derive(Default)]
struct Told(AtomicBool);

impl BranchLink for Told {
    fn send(&self, _message: Vec<u8>) -> Result<()> {
        Ok(())
    }

    fn recv(&self, _wait: Duration) -> Result<Option<Vec<u8>>> {
        let first = !self.0.swap(true, Ordering::AcqRel);
        Ok(first.then(|| Message::Decided(Decision::Committed(GLOBAL)).encode()))
    }

    fn own(&self) -> u64 {
        1
    }
}

impl Ranger for Anchors {
    fn own(&self) -> u64 {
        1
    }

    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>> {
        if self.0.lock().map_err(crate::sync::poisoned)?.contains(&range) {
            return Ok(Box::new(Told::default()));
        }
        Err(SqlError::new(Code::Connection, format!("range {range} cannot be reached")))
    }

    fn now(&self) -> u64 {
        1
    }

    fn saw(&self, _at: u64) {}

    fn outcome_waits(&self) -> (Duration, Duration) {
        WAITS
    }
}

/// A branch of the transaction anchored on `anchor` at clock reading
/// `reading`, prepared here at hybrid time `reading` with no link, having
/// written row `reading` of S.T.
fn kept(db: &Database, anchor: u64, reading: u64) -> Vec<u8> {
    let name = [anchor.to_be_bytes(), reading.to_be_bytes()].concat();
    let s = db.session("S");
    s.run(&format!("INSERT INTO T VALUES ({reading})")).unwrap();
    s.prepare_branch(&name, reading, &[]).unwrap();
    db.snapshot().unwrap().tx.branches.unserve(&name);
    name
}

/// One round of the outcomes job, failing rather than hanging if the job
/// waits.
fn round(db: &Database) -> Option<Duration> {
    let (tx, rx) = mpsc::channel();
    let asking = db.clone();
    std::thread::spawn(move || drop(tx.send(asking.ask_outcomes().unwrap())));
    rx.recv_timeout(Duration::from_secs(20)).expect("the outcomes job waited on a branch it is to end itself")
}

/// Verifies: [EXTENSION] RULES.md D4303. Two branches kept with no link,
/// the earlier prepared anchored on range 3 and the later on range 2, so
/// the later comes first by name, are each told committed at one global
/// timestamp. The job commits both in one round, and goes idle. While the
/// earlier's anchor cannot be reached, the job commits neither and waits
/// for nothing, and once it is reached commits both. Regression test
/// (R-TEST-7). The job, told the later committed, waited for the earlier,
/// which only the job itself would ask, and the seed sweep stopped whole.
#[test]
fn the_outcomes_job_commits_in_the_global_order_and_waits_for_none() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    let anchors = Arc::new(Anchors::default());
    db.set_ranger(Some(Arc::<Anchors>::clone(&anchors))).unwrap();
    kept(&db, 3, 5);
    kept(&db, 2, 6);
    anchors.0.lock().unwrap().insert(3);
    anchors.0.lock().unwrap().insert(2);
    assert_eq!(round(&db), None, "both committed in one round");
    assert!(db.prepared_branches().is_empty());
    kept(&db, 3, 7);
    kept(&db, 2, 8);
    anchors.0.lock().unwrap().remove(&3);
    assert!(round(&db).is_some(), "the later is left while the earlier is undecided");
    assert_eq!(db.prepared_branches().len(), 2, "neither committed");
    anchors.0.lock().unwrap().insert(3);
    assert_eq!(round(&db), None, "both committed once the earlier is told");
    assert!(db.prepared_branches().is_empty());
    assert_eq!(db.greatest_global(), GLOBAL);
}
