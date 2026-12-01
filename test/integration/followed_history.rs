//! A following database reads at its primary's timestamps (RULES.md
//! D1500 to D1506). Its replay keeps the versions it replaces, stamped as
//! the primary committed them, so a snapshot held reads its rows while later
//! commits replay. It reads a commit only once every commit before it is
//! applied, whatever order their records come in, an abort record naming a
//! timestamp no commit took. Promoted, it commits past every timestamp it
//! was given. A commit refused after it took a timestamp names it.

use std::sync::Arc;

use turborel::db::{Database, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Code;
use turborel::log::record::{Change, Record};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::types::TypeRegistry;

use crate::common::{exec, rows, scanned};
use crate::following;
use crate::replicated_state::committed;

/// A database logging to `log`, schema APP with T and an index on V, two
/// rows committed.
fn primary(log: &Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_log(Arc::clone(log) as Arc<dyn Log>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL, V CHAR(6))").unwrap();
    db.create_index("T_V", "APP.T", &["V"], "btree").unwrap();
    committed(&db, &["INSERT INTO T VALUES (1, 'one')", "INSERT INTO T VALUES (2, 'two')"]);
    db
}

/// Records read from a log, each with its position.
type Logged = Vec<(Lsn, Record)>;

/// A database to follow another's log.
fn following() -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db
}

/// The records of `log` from `from` on, decoded.
fn records(log: &dyn Log, from: Lsn) -> Vec<(Lsn, Record)> {
    let types = TypeRegistry::default();
    log.read_from(from).map(|read| read.map(|(at, bytes)| (at, Record::decode(&bytes, &types).unwrap())).unwrap()).collect()
}

/// `records` given to `standby` as one call.
fn replay(standby: &Database, records: &[(Lsn, Record)]) {
    let mut given = records.iter().map(|(at, record)| Ok((*at, record.encode())));
    Standby::replay(standby, &mut given).unwrap();
}

/// T's keys, as a new session of `db` reads them.
fn keys(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap()
}

/// The commit timestamp of the commit record `record`.
fn commit_at(record: &Record) -> u64 {
    match record.change {
        Change::Commit { at, .. } => at,
        _ => panic!("not a commit record: {record:?}"),
    }
}

/// Makes `record`, a commit record, commit at `at` over the floor `floor`.
fn recommit(record: &mut Record, at: u64, floor: u64) {
    if let Change::Commit { at: was, floor: below, .. } = &mut record.change {
        (*was, *below) = (at, floor);
    }
}

/// Two commits on `db`, one row each, and the records they logged in
/// `log`, the first's commit record last of its own.
fn two_commits(db: &Database, log: &dyn Log) -> (Logged, Logged) {
    let mark = log.end();
    committed(db, &["INSERT INTO T VALUES (3, 'three')", "INSERT INTO T VALUES (4, 'four')"]);
    let mut all = records(log, mark);
    let first = all.iter().position(|(_, r)| matches!(r.change, Change::Commit { .. })).unwrap();
    let second = all.split_off(first + 1);
    (all, second)
}

/// Verifies: [DESIGN] RULES.md D1500, D1502, D1504. Two commits whose
/// records come in the other order of their timestamps, the later
/// timestamp's first, as two commits racing may append them. A following
/// database given the first record reads none of its rows, as the earlier
/// timestamp may still commit, and its position applied stops before that
/// record. Given the second, it reads both, and its position applied is the
/// last. MC/DC pair, the earlier timestamp named against not named.
#[test]
fn a_following_database_reads_a_commit_whole_once_every_one_before_is_applied() {
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    let standby = following();
    replay(&standby, &records(&*log, Lsn(0)));
    let (mut first, mut second) = two_commits(&db, &*log);
    let (a, b) = (commit_at(&first.last().unwrap().1), commit_at(&second.last().unwrap().1));
    assert_eq!(b, a + 1, "one after another");
    recommit(&mut first.last_mut().unwrap().1, b, a - 1);
    recommit(&mut second.last_mut().unwrap().1, a, a - 1);
    replay(&standby, &first);
    assert_eq!(keys(&standby), ["1", "2"], "the commit at {b} waits for {a}");
    let held = first.last().unwrap().0;
    assert_eq!(standby.applied_position().unwrap(), Some(held.0 - 1));
    replay(&standby, &second);
    assert_eq!(keys(&standby), ["1", "2", "3", "4"]);
    assert_eq!(standby.applied_position().unwrap(), Some(second.last().unwrap().0.0));
}

/// Verifies: [DESIGN] RULES.md D1501, D1502. A timestamp that a commit took
/// and committed nothing at is named by an abort record. A following
/// database given the commit after it reads it once given that abort
/// record, as it reads past a commit's.
#[test]
fn an_abort_record_fills_a_timestamp_no_commit_took() {
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    let standby = following();
    replay(&standby, &records(&*log, Lsn(0)));
    let (mut first, second) = two_commits(&db, &*log);
    let a = commit_at(&first.last().unwrap().1);
    recommit(&mut first.last_mut().unwrap().1, a + 1, a - 1);
    replay(&standby, &first);
    assert_eq!(keys(&standby), ["1", "2"]);
    let (at, tx) = (Lsn(second.first().unwrap().0.0), first.last().unwrap().1.tx + 1);
    replay(&standby, &[(at, Record { tx, change: Change::Abort { at: a } })]);
    assert_eq!(keys(&standby), ["1", "2", "3"]);
    assert_eq!(standby.applied_position().unwrap(), Some(at.0));
}

/// Verifies: [DESIGN] RULES.md D1502, D1505. A snapshot held on a
/// following database reads the rows of its timestamp, by its table and by
/// an index, while commits that update, delete and insert replay and the
/// maintenance pass runs; a new snapshot reads theirs. Once the held one
/// ends, collection leaves one entry a row.
#[test]
fn a_snapshot_held_on_a_following_database_reads_its_rows_while_later_commits_replay() {
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    let standby = following();
    replay(&standby, &records(&*log, Lsn(0)));
    let held = standby.session("APP");
    held.run("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").unwrap();
    let all = "SELECT K, V FROM T ORDER BY K";
    let by_v = "SELECT K FROM T WHERE V = 'two'";
    let before = (rows(&held, all).unwrap(), rows(&held, by_v).unwrap());
    assert_eq!(before.1, ["2"]);
    let mark = log.end();
    committed(&db, &["UPDATE T SET V = 'deux' WHERE K = 2", "DELETE FROM T WHERE K = 1", "INSERT INTO T VALUES (3, 'three')"]);
    replay(&standby, &records(&*log, mark));
    standby.maintain().unwrap();
    assert_eq!((rows(&held, all).unwrap(), rows(&held, by_v).unwrap()), before, "the held snapshot reads its own rows");
    let fresh = standby.session("APP");
    assert_eq!(rows(&fresh, all).unwrap(), ["2,deux  ", "3,three "]);
    assert_eq!(rows(&fresh, by_v).unwrap(), Vec::<String>::new());
    fresh.commit().unwrap();
    held.commit().unwrap();
    standby.maintain().unwrap();
    assert_eq!(standby.index_entries("T_V").unwrap(), 2, "one entry a row, the versions replaced collected");
}

/// Verifies: [DESIGN] RULES.md D1503. Promoted, a following database
/// commits past every timestamp it replayed, so it updates a row its
/// replay wrote last, and reads its own commit.
#[test]
fn a_promoted_database_commits_past_every_timestamp_replayed() {
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    committed(&db, &["UPDATE T SET V = 'deux' WHERE K = 2"]);
    let standby = following();
    replay(&standby, &records(&*log, Lsn(0)));
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    committed(&standby, &["UPDATE T SET V = 'zwei' WHERE K = 2"]);
    assert_eq!(rows(&standby.session("APP"), "SELECT V FROM T WHERE K = 2").unwrap(), ["zwei  "]);
}

/// Verifies: [DESIGN] RULES.md D1501. A serializable commit refused at its
/// check, after it took its commit timestamp, whose records were written,
/// writes an abort record naming that timestamp, so a following database
/// given it reads past it.
#[test]
fn a_commit_refused_after_its_timestamp_names_it() {
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    let (one, two) = (db.session("APP"), db.session("APP"));
    for s in [&one, &two] {
        s.run("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").unwrap();
    }
    rows(&one, "SELECT V FROM T WHERE K = 2").unwrap();
    rows(&two, "SELECT V FROM T WHERE K = 1").unwrap();
    exec(&one, "UPDATE T SET V = 'uno' WHERE K = 1").unwrap();
    exec(&two, "UPDATE T SET V = 'dos' WHERE K = 2").unwrap();
    // Written, as a checkpoint writes an open transaction's records
    // (RULES.md D470), so its abort record follows them.
    db.write_held().unwrap();
    one.commit().unwrap();
    assert_eq!(two.commit().err().map(|e| e.code), Some(Code::Conflict));
    let last = records(&*log, Lsn(0)).pop().unwrap().1;
    let Change::Abort { at } = last.change else { panic!("not an abort record: {last:?}") };
    let first = records(&*log, Lsn(0)).iter().rev().find_map(|(_, r)| match r.change {
        Change::Commit { at, .. } => Some(at),
        _ => None,
    });
    assert_eq!(Some(at - 1), first, "it names the timestamp it took, after the commit before");
    let standby = following();
    replay(&standby, &records(&*log, Lsn(0)));
    assert_eq!(rows(&standby.session("APP"), "SELECT V FROM T ORDER BY K").unwrap(), ["uno   ", "two   "]);
    let mark = log.end();
    committed(&db, &["INSERT INTO T VALUES (5, 'five')"]);
    replay(&standby, &records(&*log, mark));
    assert_eq!(keys(&standby), ["1", "2", "5"]);
}

/// Verifies: [DESIGN] RULES.md D31, D1502. A following database's replay,
/// keeping the versions it replaces, widens the zone of each row it writes
/// as a write does. A backup's zones, summed up by its maintenance, then
/// hold a value a later commit wrote there, so a scan told a condition
/// finds the row, and a zone holding no row of a condition is passed by.
///
/// Regression test (R-TEST-7). Replayed with history kept, a write left
/// its zone as it was. A zone the backup's maintenance had summed up held
/// none of the values replayed into it after, so a scan told a condition
/// passed the row by, and a zone never grown was read whole.
#[test]
fn a_followed_write_widens_its_zone() {
    let log = Arc::new(MemoryLog::new());
    let db = Database::new();
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE Z (K INTEGER NOT NULL, V INTEGER)").unwrap();
    let values: Vec<String> = (1..=4_000).map(|k| format!("({k}, {k})")).collect();
    committed(&db, &[&format!("INSERT INTO Z VALUES {}", values.join(", "))]);
    // Opened from its files, its tables are of the store that keeps
    // history, as a backup's are.
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (standby, holds) = following::following(&fs, &log);
    following::give(&standby, &log, holds, following::last(&log));
    let high = "SELECT K FROM Z WHERE V > 3500";
    let below = |db: &Database| rows(&db.session("APP"), "SELECT K FROM Z WHERE V < 0").unwrap();
    for db in [&db, &standby] {
        assert_eq!(below(db), Vec::<String>::new());
        db.maintain().unwrap();
    }
    // Of four zones of a thousand and twenty four rows, the last alone may
    // hold a value above 3500.
    let read = scanned(&standby.session("APP"), high);
    assert!(read < 4_000, "the backup's scan passes zones by, reading {read}");
    let mark = following::last(&log);
    committed(&db, &["UPDATE Z SET V = -5 WHERE K = 10", "INSERT INTO Z VALUES (4001, -7)"]);
    following::give(&standby, &log, mark, following::last(&log));
    assert_eq!(below(&db), ["10", "4001"]);
    assert_eq!(below(&standby), ["10", "4001"], "the backup reads what its primary reads");
}
