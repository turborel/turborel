//! \[EXTENSION\] Branches whose prepare record's sync failed (RULES.md
//! D4232). Three ranges are databases of this process, range 1's the
//! coordinator's, as in `routed.rs`, each logging to a log whose syncs
//! fail while it is told to. A prepare that fails so keeps its branch, as
//! the record may stand, and the transaction rolls back on every range
//! with no branch left holding its locks.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::txn::LockWait;
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::exec;
use crate::common::held_log::HeldLog;

/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

/// The three ranges and their logs, range 1's database given the ranger,
/// T made on each with the tag range 1 drew, range 1 holding the keys
/// below 1000, range 2 those below 5000 and range 3 the rest. Locks are
/// not waited for, so one held is told at once.
fn three() -> ([Database; 3], [Arc<HeldLog>; 3], Arc<LocalRanges>) {
    let logs: [Arc<HeldLog>; 3] = std::array::from_fn(|_| Arc::new(HeldLog::default()));
    let dbs: [Database; 3] = std::array::from_fn(|i| {
        let db = Database::new();
        db.set_log(Arc::clone(&logs[i]) as Arc<dyn turborel::log::Log>).unwrap();
        db.set_lock_wait(LockWait::NoWait).unwrap();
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
    (dbs, logs, ranges)
}

/// Commits, on range 1's node, a transaction writing key 1 on range 1 and
/// key 2000 on range 2, with the log of range `failing` failing its syncs.
/// Its commit fails.
fn failed_commit(dbs: &[Database; 3], logs: &[Arc<HeldLog>; 3], failing: usize) {
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20)").unwrap();
    logs[failing].failing.store(true, Ordering::SeqCst);
    assert!(s.commit().is_err(), "the commit fails");
    logs[failing].failing.store(false, Ordering::SeqCst);
}

/// Writes key `key` of T on `db`, the range holding it, in a new
/// transaction, and commits, which fails while a branch holds its lock. A
/// database whose log failed a sync takes no more changes, so only the
/// other range's key is written again.
fn writes_again(db: &Database, key: u32) -> Result<(), String> {
    let s = db.session("APP");
    exec(&s, &format!("INSERT INTO T VALUES ({key}, 11)")).map_err(|e| format!("{e:?}"))?;
    s.commit().map_err(|e| format!("{e:?}"))
}

/// Verifies: [EXTENSION] RULES.md D4232, D3777. A coordinator whose own
/// prepare record's sync fails tells the other branches to roll back and
/// rolls back its own, so no range keeps a branch prepared and the keys
/// are written again. Regression test (R-TEST-7): the anchor's branch
/// stayed prepared on a node that went on serving, nothing ever decided
/// it, and its locks refused every writer of its rows.
#[test]
fn an_anchor_whose_prepare_record_failed_to_sync_rolls_its_branch_back() {
    let (dbs, logs, _ranges) = three();
    failed_commit(&dbs, &logs, 0);
    assert!(dbs.iter().all(|db| db.prepared_branches().is_empty()), "no branch stays prepared");
    assert_eq!(writes_again(&dbs[1], 2000), Ok(()), "range 2's branch let its lock go");
}

/// Verifies: [EXTENSION] RULES.md D4232, D3777. A branch whose prepare
/// record's sync fails answers FAILED, waits for its decision as one
/// prepared, and rolls back as the coordinator tells it, so no range
/// keeps a branch prepared and the keys are written again. Regression
/// test (R-TEST-7): the branch stayed prepared with its link ended, so it
/// never asked its anchor, and its locks refused every writer of its
/// rows.
#[test]
fn a_branch_whose_prepare_record_failed_to_sync_learns_the_rollback() {
    let (dbs, logs, _ranges) = three();
    failed_commit(&dbs, &logs, 1);
    assert!(dbs.iter().all(|db| db.prepared_branches().is_empty()), "no branch stays prepared");
    assert_eq!(writes_again(&dbs[0], 1), Ok(()), "range 1's branch let its lock go");
}
