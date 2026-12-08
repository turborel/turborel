//! The position a following database answers it has applied (RULES.md
//! D194, D1504, D4285). It passes no record its replay has not applied, so a
//! read that waits for it reads every commit before it.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::log::record::{Change, Record};
use turborel::log::{FileLog, FileLogOptions, Log, Lsn, MemoryLog};
use turborel::params::Load;
use turborel::value::Value;
use turborel::value::types::TypeRegistry;

use crate::common::{Scratch, number, os, rows};

/// Loads one group into G, a table of the column store, in a database
/// opened from files in `dir`, closed after. Its log holds the group's
/// record.
fn loaded(dir: &Path) {
    let db = Database::new();
    db.open_files(&os(), dir, &OpenOptions::default()).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE G (K INTEGER NOT NULL, V INTEGER) USING columnstore \
         WITH (COLUMNSTORE.GROUP_ROWS = 4096, COLUMNSTORE.LOAD = 'GROUPS')",
    )
    .unwrap();
    let s = db.session("APP");
    let p = s.prepare("INSERT INTO G (K, V) VALUES (?, ?)").unwrap();
    let given: Vec<Vec<Value>> = (0..4_096_i64).map(|k| vec![number(k), number(k % 7)]).collect();
    s.execute_prepared_rows(&p, &given, Load::Going).unwrap();
    s.execute_prepared_rows(&p, &[], Load::Ending).unwrap();
    s.commit().unwrap();
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1504. A replay that fails as it applies a
/// commit leaves the position applied where it was, so it never answers a
/// position whose commit it did not apply. The group record of a load is
/// given an extent that is not whole, which its replay refuses (SQLCODE
/// -916) after every record was read.
#[test]
fn a_replay_that_fails_moves_no_position_applied() {
    let log = Arc::new(MemoryLog::new());
    let mark = {
        let db = Database::new();
        db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION B CREATE TABLE S (K INTEGER)").unwrap();
        log.end()
    };
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    let before = Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    assert_eq!(standby.applied_position().unwrap(), Some(before.0));

    let scratch = Scratch::new("applied-position");
    let dir = scratch.path("loaded");
    loaded(&dir);
    let (loads, _) = FileLog::open(os(), &dir.join("log"), &turborel::hash::builtin(), &[], FileLogOptions::default()).unwrap();
    let types = TypeRegistry::default();
    let (mut broken, mut groups) = (Vec::new(), 0);
    for read in loads.read_from(Lsn(0)) {
        let (at, bytes) = read.unwrap();
        let mut record = Record::decode(&bytes, &types).unwrap();
        if let Change::GroupLoaded(group) = &mut record.change {
            group.extent = vec![0; 8];
            groups += 1;
        }
        broken.push(Ok((Lsn(at.0 + mark.0), record.encode())));
    }
    assert_eq!(groups, 1, "the load logged its group");
    let failed = Standby::replay(&standby, &mut broken.into_iter());
    assert!(failed.is_err(), "the extent is not whole");
    assert_eq!(standby.applied_position().unwrap(), Some(before.0), "nothing of the failed replay was applied");
    assert_eq!(rows(&standby.session("B"), "SELECT K FROM S").unwrap(), Vec::<String>::new());
}

/// Verifies: [EXTENSION] RULES.md D4285, D1504, D1512. A following
/// database told it replayed through a position its log holds no record
/// of its own up to moves its position applied there, and never past what
/// it was told or back. A read of a log node behind its writer answers
/// through where that node committed, short of the writer's last record,
/// so the position applied stays short of the writer's and a part asked
/// at the writer's snapshot is declined. Positions past the last record
/// that hold only the group's own records, as a claim or a floor, are
/// passed once a read through them gave none. A primary's position is its
/// log's end, whatever it is told.
#[test]
fn a_following_database_passes_only_positions_a_read_found_no_record_through() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION B CREATE TABLE S (K INTEGER)").unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    let last = Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    let s = primary.session("B");
    s.run("INSERT INTO S VALUES (1)").unwrap();
    s.commit().unwrap();
    let writer = log.end().0 - 1;
    assert!(writer > last.0, "the writer wrote past what the standby replayed");

    standby.replayed_through(last).unwrap();
    assert_eq!(standby.applied_position().unwrap(), Some(last.0), "a node behind told no more than was replayed");
    assert!(standby.applied_position().unwrap() < Some(writer), "short of the writer's snapshot, so its part is declined");
    standby.replayed_through(Lsn(1)).unwrap();
    assert_eq!(standby.applied_position().unwrap(), Some(last.0), "never back");

    let rest: Vec<_> = log.read_from(Lsn(last.0 + 1)).collect();
    let replayed = Standby::replay(&standby, &mut rest.into_iter()).unwrap();
    assert_eq!(replayed.0, writer);
    standby.replayed_through(Lsn(writer + 2)).unwrap();
    assert_eq!(standby.applied_position().unwrap(), Some(writer + 2), "the group's own records after the last passed");
    assert_eq!(rows(&standby.session("B"), "SELECT K FROM S").unwrap(), ["1"]);

    let end = primary.applied_position().unwrap();
    primary.replayed_through(Lsn(writer + 9)).unwrap();
    assert_eq!(primary.applied_position().unwrap(), end, "a primary passes nothing");
}
