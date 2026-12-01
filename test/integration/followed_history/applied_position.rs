//! The position a following database answers it has applied (RULES.md
//! D194, D1504). It passes no record its replay has not applied, so a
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
