//! Unit tests of the outcomes job's asking of the ranges a decision kept
//! here awaits, and of the anchor's answer while it is not open
//! (`outcome.rs`, RULES.md D4299, D4300).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::db::Database;
use crate::error::{Code, Result, SqlError};
use crate::span::wire::Decision;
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
