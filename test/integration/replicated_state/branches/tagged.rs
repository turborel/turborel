//! \[EXTENSION\] The span tags of tables made again from the log (RULES.md
//! D4234). A spanning table's tag is drawn by its node's ranger or given
//! by the coordinator that ran its definition, and a database made again
//! from its log, by recovery or by a standby promoted, has neither as it
//! replays. The definition's record keeps the tags, so each table is made
//! again with the tag it had, as every range's copy of it has.

use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, OpenOptions, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::span::{Bounds, Interval, Ranger};
use turborel_test_support::spans::LocalRanges;

use crate::common::{Scratch, after_crash, exec};

/// A tag a coordinator drew on range 7, as a branch is given it.
const GIVEN: u64 = 7_696_581_394_435;

/// The table named `ident` of schema APP.
fn named(ident: &str) -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: ident.into() }
}

/// Makes `db` range 1's, its ranger drawing tags and its bounds all keys,
/// then schema APP with table T, and in a transaction table U, whose
/// definitions are logged as a schema and as a schema statement. U is
/// given `given` as a branch is by its coordinator, if any. Returns the
/// tags of T and U.
fn made(db: &Database, given: Option<u64>) -> (u64, u64) {
    db.set_ranger(Some(LocalRanges::new(1) as Arc<dyn Ranger>)).unwrap();
    db.set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: None }, (0, 0))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let s = db.session("APP");
    if let Some(tag) = given {
        s.set_span_tags(vec![(named("U"), tag)]).unwrap();
    }
    exec(&s, "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    s.commit().unwrap();
    let tag = |t: &str| db.span_tag(&named(t)).unwrap().unwrap();
    (tag("T"), tag("U"))
}

/// The tags of T and U in `db`, made again with no ranger.
fn tags(db: &Database) -> (u64, u64) {
    let tag = |t: &str| db.span_tag(&named(t)).unwrap().unwrap();
    (tag("T"), tag("U"))
}

/// Verifies: [EXTENSION] RULES.md D4234, D3771. A database opened again
/// from its log, no ranger told yet, makes each spanning table with the
/// tag it had, drawn or given. Regression test (R-TEST-7): it took tag 0,
/// as no ranger drew one, so a range's copy of a table refused every piece
/// its coordinator sent of it.
#[test]
fn a_table_made_again_after_a_crash_keeps_its_span_tag() {
    let scratch = Scratch::new("span-tags-crash");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    let first = made(&crashed, Some(GIVEN));
    assert_ne!(first.0, 0, "T spans ranges");
    assert_eq!(first.1, GIVEN, "U took the tag it was given");
    let db = open();
    assert_eq!(tags(&db), first);
    drop(crashed);
}

/// Verifies: [EXTENSION] RULES.md D4234, D3771. A standby promoted makes
/// each spanning table its primary made with the tag it had there.
/// Regression test (R-TEST-7): it took tag 0.
#[test]
fn a_standby_promoted_keeps_each_tables_span_tag() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let first = made(&primary, None);
    primary.write_held().unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(tags(&standby), first);
}
