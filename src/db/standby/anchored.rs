//! Unit tests of an anchor's prepare met by a database promoted (RULES.md
//! D4304). The anchor's branch is not kept again, so the promotion ends
//! its transaction with an abort record, and a database following the log
//! after holds it open no longer, nor keeps the log from its prepare.

use std::sync::Arc;

use crate::db::{Database, Standby};
use crate::log::{Log, Lsn, MemoryLog};
use crate::sync::lock_builtin;

/// The position of the first record a database following holds of a
/// transaction open, if it holds one.
fn held_from(db: &Database) -> Option<Lsn> {
    lock_builtin(&db.snapshot().unwrap().tx.followed).values().filter_map(|held| held.first()).min()
}

/// Verifies: [EXTENSION] RULES.md D4304, D3777. A standby promoted that
/// replayed an anchor's prepare with no end keeps no branch, appends an
/// abort record for it, and answers rolled back. A database that follows
/// the log after holds no transaction open, so its checkpoint keeps the
/// log from no position of that prepare. Regression test (R-TEST-7): the
/// anchor's prepare was held as a branch's, so it was given no end, and
/// every database that followed held it open and kept the log from its
/// first record for good.
#[test]
fn a_promotion_ends_an_anchor_prepare_so_no_follower_holds_it_open() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let s = primary.session("S");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.prepare_branch(b"anchored", 5, &[2]).unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    assert!(held_from(&standby).is_some(), "held open while it follows");
    standby.promote(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    assert!(standby.prepared_branches().is_empty(), "an anchor's branch is not kept again");
    assert_eq!(standby.branch_outcome(b"anchored").unwrap(), crate::span::wire::Decision::Aborted);
    let later = Database::new();
    later.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&later, &mut log.read_from(Lsn(0))).unwrap();
    assert_eq!(held_from(&later), None, "its abort record ends it for every follower");
}
