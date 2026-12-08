//! \[EXTENSION\] Branches whose prepare their database refused before any
//! record of them reached the log (RULES.md D4304). Three ranges are
//! databases of this process, as in `unsynced.rs`. Range 2's database
//! stops taking changes, a sync of another transaction failing, after a
//! branch there wrote and before it prepares. The log holds nothing of a
//! branch none of whose records was appended, so its rollback ends it at
//! once with no abort record and its locks go. One some of whose records
//! the log holds stays held until the range is opened again.

use std::sync::atomic::Ordering;

use turborel::db::Database;
use turborel::log::Log;
use turborel::span::TxnState;
use turborel::span::wire::Decision;

use super::unsynced::{three, writes_again};
use crate::common::held_log::HeldLog;
use crate::common::{exec, rows};

/// Stops `db`, range 2's database logging to `log`, taking changes, as a
/// commit of key 4500 whose sync fails does.
fn stopped(db: &Database, log: &HeldLog) {
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (4500, 1)").unwrap();
    log.failing.store(true, Ordering::SeqCst);
    assert!(s.commit().is_err(), "the sync fails");
    log.failing.store(false, Ordering::SeqCst);
    assert!(writes_again(db, 4600).is_err(), "range 2 takes no change");
}

/// Verifies: [EXTENSION] RULES.md D4304, D3777. A branch whose database
/// stopped taking changes after it wrote, none of its records yet in the
/// log, is refused its prepare and kept, and rolls back as the coordinator
/// tells it. Nothing of it is in the log, so it ends at once with no abort
/// record, its locks let go, and the anchor shows the transaction rolled
/// back and answers it aborted. Regression test (R-TEST-7): its rollback,
/// with no abort record to make durable, held the branch in doubt and
/// stopped its database for good, though the log held nothing of it.
#[test]
fn a_branch_none_of_whose_records_reached_the_log_ends_at_once_when_rolled_back() {
    let (dbs, logs, _bounds, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10), (2000, 20)").unwrap();
    stopped(&dbs[1], &logs[1]);
    assert!(s.commit().is_err(), "range 2 refuses its prepare");
    drop(s);
    assert!(dbs.iter().all(|db| db.prepared_branches().is_empty()), "no range keeps a branch");
    let shown = dbs[0].transactions_over_ranges();
    let ended = shown.iter().find(|t| t.anchor).expect("the anchor shows the transaction");
    assert_eq!(ended.state, TxnState::RolledBack, "the anchor shows it rolled back: {shown:?}");
    assert_eq!(dbs[0].branch_outcome(&ended.name).unwrap(), Decision::Aborted);
    let read = dbs[1].session("APP");
    assert_eq!(rows(&read, "SELECT COUNT(*) FROM T WHERE K = 2000").unwrap(), ["0"], "range 2 serves, its row gone");
    drop(read.rollback());
    assert_eq!(writes_again(&dbs[0], 1), Ok(()), "range 1's branch let its lock go");
}

/// Verifies: [EXTENSION] RULES.md D4304. A branch that wrote past what a
/// transaction holds back, so its records reached the log, and whose
/// database then stopped taking changes, is refused its prepare and kept.
/// Told to roll back, it appends no abort record, as a stopped database
/// appends none, so it stays held, as the log may hold its records,
/// until the range is opened again. Regression test (R-TEST-7): a branch
/// none of whose records reached the log ending at once must not end one
/// whose records did.
#[test]
fn a_branch_some_of_whose_records_reached_the_log_stays_held_when_rolled_back() {
    let (dbs, logs, _bounds, _ranges) = three();
    let load = dbs[1].session("APP");
    let values: Vec<String> = (1000..4000).map(|k| format!("({k}, 0)")).collect();
    exec(&load, &format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    load.commit().unwrap();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    let before = logs[1].end();
    // Each pass logs a change of every row of range 2's, so a few passes
    // hold more than a transaction holds back, and its records are written.
    for _ in 0..8 {
        exec(&s, "UPDATE T SET V = V + 1 WHERE K >= 1000 AND K < 4000").unwrap();
    }
    assert!(logs[1].end() > before, "the branch's records reached range 2's log");
    stopped(&dbs[1], &logs[1]);
    assert!(s.commit().is_err(), "range 2 refuses its prepare");
    drop(s);
    assert_eq!(dbs[1].prepared_branches().len(), 1, "range 2 holds its branch until it is opened again");
    assert!(dbs[0].prepared_branches().is_empty(), "range 1 rolled its branch back");
    assert_eq!(writes_again(&dbs[0], 1), Ok(()), "range 1's branch let its lock go");
}
