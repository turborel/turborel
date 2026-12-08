//! \[EXTENSION\] Branches whose prepare record's sync failed (RULES.md
//! D4232, D4304). Three ranges are databases of this process, range 1's
//! the coordinator's, as in `routed.rs`, each logging to a log whose syncs
//! fail while it is told to. A prepare that fails so keeps its branch, as
//! the record may stand, and the transaction rolls back. The failed range
//! takes no more changes, so its branch stays held in doubt until the
//! range is opened again from its log, where it ends rolled back as every
//! other range did and the range takes writes again.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::log::Log;
use turborel::span::wire::Decision;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::threads::JobPolicy;
use turborel::txn::LockWait;
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::held_log::HeldLog;
use crate::common::{exec, rows};

/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

/// The three ranges and their logs, range 1's database given the ranger,
/// T made on each with the tag range 1 drew, range 1 holding the keys
/// below 1000, range 2 those below 5000 and range 3 the rest. Locks are
/// not waited for, so one held is told at once.
pub(super) fn three() -> ([Database; 3], [Arc<HeldLog>; 3], [Bounds; 3], Arc<LocalRanges>) {
    let logs: [Arc<HeldLog>; 3] = std::array::from_fn(|_| Arc::new(HeldLog::default()));
    let dbs: [Database; 3] = std::array::from_fn(|i| {
        let db = Database::new();
        db.set_log(Arc::clone(&logs[i]) as Arc<dyn Log>).unwrap();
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
    let bounds = [
        Bounds::serving(1, Interval { low: Vec::new(), high: Some(low.clone()) }, (0, 2)),
        Bounds::serving(2, Interval { low, high: Some(high.clone()) }, (1, 3)),
        Bounds::serving(3, Interval { low: high, high: None }, (2, 0)),
    ];
    for (db, served) in dbs.iter().zip(&bounds) {
        db.set_span_bounds(served.clone()).unwrap();
    }
    (dbs, logs, bounds, ranges)
}

/// The range served by `dbs[at]` opened again from its log `log`, its
/// jobs run only as a test asks, serving `bounds`. It takes the place of
/// `dbs[at]` in `ranges`, range 1's ranger, and a range other than range
/// 1 reaches the other two through a ranger of its own. Its due jobs are
/// run, so a branch it keeps asks its anchor.
fn opened_again(dbs: &[Database; 3], (at, log, bounds): (usize, &Arc<HeldLog>, &Bounds), ranges: &LocalRanges) -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.recover(Arc::clone(log) as Arc<dyn Log>).unwrap();
    db.set_span_bounds(bounds.clone()).unwrap();
    let range = u64::try_from(at + 1).unwrap();
    if at != 0 {
        let reaching = LocalRanges::new(range);
        reaching.hold(1, &dbs[0]);
        for other in (2..=3).filter(|&r| r != range) {
            reaching.hold(other, &dbs[usize::try_from(other - 1).unwrap()]);
        }
        db.set_ranger(Some(reaching as Arc<dyn Ranger>)).unwrap();
        ranges.hold(range, &db);
    }
    db.run_due().unwrap();
    db
}

/// Checks no range of `ranges` keeps a branch and none holds a row of T.
fn rolled_back_everywhere(ranges: &[&Database]) {
    for db in ranges {
        assert!(db.prepared_branches().is_empty(), "no range keeps a branch");
        let read = db.session("APP");
        assert_eq!(rows(&read, "SELECT COUNT(*) FROM T").unwrap(), ["0"], "the rows are gone");
        drop(read.rollback());
    }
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
/// database whose log failed a sync takes no more changes, so its range
/// is written again only once opened again from its log.
pub(super) fn writes_again(db: &Database, key: u32) -> Result<(), String> {
    let s = db.session("APP");
    exec(&s, &format!("INSERT INTO T VALUES ({key}, 11)")).map_err(|e| format!("{e:?}"))?;
    s.commit().map_err(|e| format!("{e:?}"))
}

/// Verifies: [EXTENSION] RULES.md D4232, D4304, D3777. A coordinator
/// whose own prepare record's sync fails tells the other branches to roll
/// back, and they do. Its own range takes no more changes, so its branch,
/// whose abort record cannot be made durable, stays held in doubt. Opened
/// again from its log, the anchor finds a prepare record and no commit
/// record, so it keeps no branch and answers rolled back, every range
/// agrees and holds no row, and both ranges take writes again.
/// Regression test (R-TEST-7): the anchor's branch stayed prepared on a
/// node that went on serving, nothing ever decided it, and its locks
/// refused every writer of its rows.
#[test]
fn an_anchor_whose_prepare_record_failed_to_sync_rolls_its_branch_back() {
    let (dbs, logs, bounds, ranges) = three();
    failed_commit(&dbs, &logs, 0);
    let held = dbs[0].prepared_branches();
    assert_eq!(held.len(), 1, "the anchor holds its branch until it is opened again");
    assert!(dbs[1..].iter().all(|db| db.prepared_branches().is_empty()), "the other branches rolled back");
    let again = opened_again(&dbs, (0, &logs[0], &bounds[0]), &ranges);
    assert_eq!(again.branch_outcome(&held[0].name).unwrap(), Decision::Aborted);
    rolled_back_everywhere(&[&again, &dbs[1], &dbs[2]]);
    assert_eq!(writes_again(&again, 1), Ok(()), "range 1 takes writes again");
    assert_eq!(writes_again(&dbs[1], 2000), Ok(()), "range 2's branch let its lock go");
}

/// Verifies: [EXTENSION] RULES.md D4232, D4304, D3777. A branch whose
/// prepare record's sync fails answers FAILED and the coordinator rolls
/// the transaction back. The branch's range takes no more changes, so the
/// branch, told to roll back, stays held in doubt. Opened again from its
/// log, the range keeps the branch prepared and asks its anchor, which
/// answers rolled back, so every range agrees and holds no row, and both
/// ranges take writes again. Regression test (R-TEST-7): the branch
/// stayed prepared with its link ended, so it never asked its anchor, and
/// its locks refused every writer of its rows.
#[test]
fn a_branch_whose_prepare_record_failed_to_sync_learns_the_rollback() {
    let (dbs, logs, bounds, ranges) = three();
    failed_commit(&dbs, &logs, 1);
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 holds its branch until it is opened again");
    let again = opened_again(&dbs, (1, &logs[1], &bounds[1]), &ranges);
    rolled_back_everywhere(&[&dbs[0], &again, &dbs[2]]);
    assert_eq!(writes_again(&dbs[0], 1), Ok(()), "range 1's branch let its lock go");
    assert_eq!(writes_again(&again, 2000), Ok(()), "range 2 takes writes again");
}

/// Verifies: [EXTENSION] RULES.md D4232, D4304, D3777. A coordinator
/// whose own prepare record the log refuses, a member down, keeps its
/// branch, as the record may have reached the log, and tells the other
/// branches to roll back. Its log takes the abort record and syncs it, so
/// it rolls its own branch back too, its locks let go once that record is
/// durable, and its range serves on. Every range holds no row and takes
/// writes again. Regression test (R-TEST-7): the anchor's branch stayed
/// prepared on a node that went on serving, nothing ever decided it, and
/// its locks refused every writer of its rows.
#[test]
fn an_anchor_whose_prepare_record_was_refused_rolls_its_branch_back_and_serves_on() {
    let (dbs, logs, _bounds, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20)").unwrap();
    logs[0].refusing_prepare.store(true, Ordering::SeqCst);
    assert!(s.commit().is_err(), "the commit fails");
    logs[0].refusing_prepare.store(false, Ordering::SeqCst);
    drop(s);
    rolled_back_everywhere(&[&dbs[0], &dbs[1], &dbs[2]]);
    assert_eq!(writes_again(&dbs[0], 1), Ok(()), "range 1's branch let its lock go");
    assert_eq!(writes_again(&dbs[1], 2000), Ok(()), "range 2's branch let its lock go");
}

/// Verifies: [EXTENSION] RULES.md D4232, D4304, D3777. A branch whose
/// prepare record its log refused, a member down, keeps the branch, as
/// the record may have reached the log, answers FAILED and waits for its
/// decision on its link. Told to roll back, its log takes the abort record
/// and syncs it, so the branch ends before the coordinator's commit is
/// answered, and its range serves on. Regression test (R-TEST-7): the
/// branch ended its link's service on FAILED, so it heard no decision and
/// its locks refused every writer of its rows.
#[test]
fn a_branch_whose_prepare_record_was_refused_learns_the_rollback_on_its_link() {
    let (dbs, logs, _bounds, _ranges) = three();
    dbs[1].set_job_policy(JobPolicy::Manual).unwrap();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20)").unwrap();
    logs[1].refusing_prepare.store(true, Ordering::SeqCst);
    assert!(s.commit().is_err(), "the commit fails");
    logs[1].refusing_prepare.store(false, Ordering::SeqCst);
    drop(s);
    rolled_back_everywhere(&[&dbs[0], &dbs[1], &dbs[2]]);
    assert_eq!(writes_again(&dbs[0], 1), Ok(()), "range 1's branch let its lock go");
    assert_eq!(writes_again(&dbs[1], 2000), Ok(()), "range 2's branch let its lock go");
}
