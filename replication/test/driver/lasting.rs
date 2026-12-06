//! A backup's database is given the records committed only through where
//! its journal's delivered entries are durable, so a crash that loses its
//! unsynced writes opens it again serving nothing older than it served
//! (RULES.md D4140, D4141).

use std::path::Path;
use std::sync::Arc;

use turborel::db::Database;
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::{FileLog, FileLogOptions, Log, Lsn, MemoryLog};
use turborel_replication::driver::Unwatched;
use turborel_replication::{Driver, Journal, LogJournal, Output, Parts, Role};
use turborel_test_support::database::{crc32c, rows};
use turborel_test_support::volatile::VolatileFileSystem;

use super::{Scripted, Stepping, holds_again, opened, parts, persisted, two_rows};

/// Verifies: [DESIGN] RULES.md D4140, D4141, D1413 [VRR §4.3]. A backup
/// whose journal is a file log on a disk that loses what was not synced is
/// given two rows committed. Its inputs, the database's work and its sync
/// are each carried out alone, and it stops as soon as its database serves
/// both rows. It then crashes. Its journal, opened again from what the
/// disk kept, says the records were given, and its database opened again
/// serves both rows before any turn. Regression test (R-TEST-7). The
/// database was given the records before the entry saying so was synced,
/// so a crash that lost the entry opened the backup serving neither row,
/// as its database recovered nothing past its checkpoint.
#[test]
fn a_backup_opened_again_after_a_crash_serves_nothing_older() {
    let (records, through) = two_rows();
    let outputs: Vec<Output> = persisted(&records).chain([Output::Deliver { through }]).collect();
    let (volatile, driver) = on_a_volatile_disk(outputs);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, holds) = opened(&fs, &driver);
    driver.join(holds).unwrap();
    let mut served = Vec::new();
    for _ in 0..records.len().saturating_add(2_usize) {
        driver.move_inputs().unwrap();
        driver.carry_out(&db).unwrap();
        served = serves(&db);
        if !served.is_empty() {
            break;
        }
        driver.move_durable().unwrap();
        driver.carry_out(&db).unwrap();
        served = serves(&db);
        if !served.is_empty() {
            break;
        }
    }
    assert_eq!(served, ["1", "2"], "the backup serves both rows");
    drop((db, driver));
    holds_again(&fs, crashed(&volatile), through);
}

/// Verifies: [DESIGN] RULES.md D4142, D1413. A primary's driver told its
/// records committed, then deposed, has its journal made durable before
/// its database is opened again in place, so the database opened again
/// serves both rows, and so does one opened again after a crash that
/// loses what was not synced. Regression test (R-TEST-7). Opened again in
/// place through an entry not yet synced, a deposed primary served rows a
/// crash then took from it.
#[test]
fn a_primary_deposed_opens_again_through_what_lasts() {
    let (records, through) = two_rows();
    let outputs: Vec<Output> = persisted(&records).chain([Output::Committed(through), Output::Role(Role::Backup)]).collect();
    let (volatile, driver) = on_a_volatile_disk(outputs);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, holds) = opened(&fs, &driver);
    driver.join(holds).unwrap();
    for _ in 0..records.len() {
        driver.move_inputs().unwrap();
        driver.move_durable().unwrap();
    }
    driver.move_inputs().unwrap();
    driver.move_inputs().unwrap();
    driver.carry_out(&db).unwrap();
    assert!(driver.failed().is_none(), "{:?}", driver.failed());
    assert_eq!(serves(&db), ["1", "2"], "opened again in place through what its group committed");
    drop((db, driver));
    holds_again(&fs, crashed(&volatile), through);
}

/// A driver of `outputs` whose journal is a file log on a disk that loses
/// what was not synced, and that disk.
fn on_a_volatile_disk(outputs: Vec<Output>) -> (Arc<VolatileFileSystem>, Arc<Driver>) {
    let volatile = Arc::new(VolatileFileSystem::new());
    let disk: Arc<dyn FileSystem> = Arc::<VolatileFileSystem>::clone(&volatile);
    let file = FileLog::create(disk, Path::new(JOURNAL), crc32c(), FileLogOptions::default()).unwrap();
    let (journal, _) = LogJournal::open(Arc::new(file)).unwrap();
    let driver =
        Driver::new(Parts { journal: Box::new(journal), ..parts(Box::new(Scripted(outputs)), Arc::new(Stepping), Arc::new(Unwatched)) });
    (volatile, driver)
}

/// The journal's directory.
const JOURNAL: &str = "/journal";

/// The journal kept on `volatile` as a crash leaves it.
fn crashed(volatile: &Arc<VolatileFileSystem>) -> Arc<dyn Log> {
    volatile.crash().unwrap();
    let disk: Arc<dyn FileSystem> = Arc::<VolatileFileSystem>::clone(volatile);
    let (reopened, _) = FileLog::open(disk, Path::new(JOURNAL), &[crc32c()], &[], FileLogOptions::default()).unwrap();
    Arc::new(reopened)
}

/// The rows the database serves of table T, none if it holds no table.
fn serves(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap_or_default()
}

/// Verifies: [DESIGN] RULES.md D4140. A journal kept in a log tells its
/// delivered entries durable only once a sync covering them has returned.
/// One written while a sync flies waits for the next, and a flush makes
/// every one durable.
#[test]
fn a_delivered_entry_is_told_durable_once_its_sync_returns() {
    let (mut journal, _) = LogJournal::open(Arc::new(MemoryLog::new())).unwrap();
    journal.persist(Lsn(1_u64), b"a").unwrap();
    journal.persist(Lsn(2_u64), b"b").unwrap();
    journal.delivered(Lsn(1_u64)).unwrap();
    assert_eq!(journal.delivered_durable(), Some(Lsn(0_u64)), "written, not synced");
    journal.sync().unwrap();
    assert_eq!(journal.delivered_durable(), Some(Lsn(1_u64)), "synced");
    let wait = journal.begin_sync().unwrap().expect("a journal in a log syncs apart");
    journal.delivered(Lsn(2_u64)).unwrap();
    wait().unwrap();
    journal.end_sync();
    assert_eq!(journal.delivered_durable(), Some(Lsn(1_u64)), "written after its sync began, so not yet durable");
    journal.flush().unwrap();
    assert_eq!(journal.delivered_durable(), Some(Lsn(2_u64)), "flushed");
}
