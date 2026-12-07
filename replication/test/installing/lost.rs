//! A state refused as before its fetcher's journal is served again from a
//! checkpoint the member serving takes as asked (RULES.md D3805), and a
//! database whose log was lost keeps its files, serves nothing, and takes
//! its group's state or whole log (RULES.md D3806).

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlState};
use turborel::files::REMADE;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel_replication::driver::StateRefusal;
use turborel_replication::{Output, ReplicaId, Role};
use turborel_test_support::database::rows;

use super::{Fetcher, Given, SERVING, carried};

/// A database of `fs` at `dir`, its log's positions following each other
/// as a group's do and its checkpoints taken only as asked, given 100
/// rows before its checkpoint and 50 after, as a group that then writes
/// nothing more leaves it.
fn quiet_since_checkpoint(fs: &Arc<dyn FileSystem>, dir: &str) -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(Given(Arc::new(MemoryLog::new())))).unwrap();
    db.open_files(fs, Path::new(dir), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, S CHAR(200))").unwrap();
    let filling = db.session("APP");
    for k in 0_i32..100_i32 {
        filling.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
    }
    filling.commit().unwrap();
    db.checkpoint().unwrap();
    for k in 100_i32..150_i32 {
        filling.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
        filling.commit().unwrap();
    }
    drop(filling);
    db
}

/// Verifies: [DESIGN] RULES.md D3805, D3802. A replica whose journal
/// begins after where the state of a quiet group's member ends, as one
/// that took a checkpoint the member serving did not, refuses that state
/// as before and asks the member for a checkpoint. Fetching again, it is
/// served a fresh export, for which the member takes a checkpoint first,
/// though none was due, and it installs that state with every row. Regression test (R-TEST-7): the member
/// served the state of its old checkpoint again at every fetch, so the
/// replica refused it until a checkpoint came due, which in a group
/// writing nothing never did.
#[test]
fn a_state_refused_before_the_journal_is_served_again_from_a_checkpoint_taken() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let (_, through) = carried(&mut *source.export().unwrap());
    let taken = source.checkpoints_taken();
    let first = Lsn(through.0 + 1);
    let fetcher = Fetcher::new(first);
    // Only a driver, which serves `source`.
    let serving = Fetcher::new(Lsn(0));
    fetcher.ask(Output::FetchState { from: SERVING });
    for _ in 0_u32..2_000_u32 {
        fetcher.driver.move_on().unwrap();
        for request in fetcher.taken(SERVING) {
            serving.inbox.push(ReplicaId(1), request);
        }
        serving.driver.move_on().unwrap();
        serving.driver.carry_out(&source).unwrap();
        for answer in serving.taken(ReplicaId(1)) {
            fetcher.inbox.push(SERVING, answer);
        }
        fetcher.driver.carry_out(&fetcher.db).unwrap();
        if !fetcher.asked.installed.lock().unwrap().is_empty() {
            break;
        }
    }
    assert!(fetcher.driver.failed().is_none(), "{:?}", fetcher.driver.failed());
    assert_eq!(*fetcher.refused.lock().unwrap(), [(SERVING, StateRefusal::Before { through, first })], "refused once");
    assert_eq!(fetcher.asked.installed.lock().unwrap().len(), 1_usize, "installed the second time");
    assert_eq!(source.checkpoints_taken(), taken + 1, "one checkpoint taken, as asked");
    assert_eq!(rows(&fetcher.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
}

/// The bytes of each catalog file `fs` holds at `/db`.
fn catalogs(fs: &Arc<dyn FileSystem>) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    for n in 0_u8..2 {
        let path = Path::new("/db").join(format!("catalog.{n}"));
        if fs.exists(&path).unwrap() {
            let file = fs.open(&path, OpenMode::ReadOnly).unwrap();
            let mut bytes = vec![0_u8; usize::try_from(file.size().unwrap()).unwrap()];
            let mut at = 0_usize;
            while at < bytes.len() {
                at += file.read_at(&mut bytes[at..], u64::try_from(at).unwrap()).unwrap();
            }
            found.push(bytes);
        }
    }
    found
}

/// A replica's database in `fs` at `/db` that installed `source`'s state,
/// of a checkpoint taken first, and was closed, and then its journal
/// lost, opened again over an empty one, as when `log/` was removed, with
/// the bytes of its catalog files as it was closed.
fn lost_log(fs: &Arc<dyn FileSystem>, source: &Database) -> (Fetcher, Vec<Vec<u8>>) {
    source.checkpoint().unwrap();
    let before = Fetcher::over(Lsn(0), Arc::clone(fs));
    before.fetch(&mut *source.export().unwrap());
    before.driver.carry_out(&before.db).unwrap();
    assert_eq!(rows(&before.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
    before.db.close().unwrap();
    drop(before);
    let kept = catalogs(fs);
    (Fetcher::over(Lsn(0), Arc::clone(fs)), kept)
}

/// Verifies: [DESIGN] RULES.md D3806, D57. A replica's database whose
/// journal was lost, as when `log/` was removed, keeps its files as they
/// were, its catalog unchanged and its directory not marked made again. It
/// holds the log through 0, awaits its group's state, and refuses a read
/// (SQLCODE -917) rather than answer it empty, and a login as one to make
/// again (SQLSTATE 08T02, RULES.md D4200). It then installs the group's
/// state whole, holds every row and takes logins. Regression test (R-TEST-7): its files
/// were removed as it opened and an empty database made in their place,
/// which answered reads empty, its table gone.
#[test]
fn a_database_whose_log_was_lost_keeps_its_files_and_takes_the_state() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (f, kept) = lost_log(&node, &source);
    assert_eq!(f.driver.holds(), Lsn(0));
    assert!(Standby::awaits_state(&f.db));
    assert_eq!(catalogs(&node), kept, "its catalog is kept as it was");
    assert!(!node.exists(&Path::new("/db").join(REMADE)).unwrap());
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Err(Code::TransactionState), "a read is refused");
    assert_eq!(f.db.login_service().unwrap_err().sqlstate(), SqlState::REOPENING, "a login is refused");
    f.fetch(&mut *source.export().unwrap());
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert!(!Standby::awaits_state(&f.db));
    assert!(f.db.login_service().is_ok(), "a login is taken");
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["150".to_owned()]));
}

/// Verifies: [DESIGN] RULES.md D3806, D3804. A replica whose journal was
/// lost, made primary while no member gives it the state, as a group of
/// one whose `log/` was removed is, waits to serve, told so, its driver
/// going on, and its database is never promoted. Regression test
/// (R-TEST-7): its database, made anew empty, was promoted at once and
/// served an empty database.
#[test]
fn a_primary_whose_log_was_lost_never_serves_an_empty_database() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (f, _) = lost_log(&node, &source);
    f.ask(Output::Role(Role::Primary { view: 1 }));
    f.driver.move_on().unwrap();
    f.driver.carry_out(&f.db).unwrap();
    assert!(f.driver.failed().is_none(), "{:?}", f.driver.failed());
    assert_eq!(*f.served.lock().unwrap(), [(1, Some((Lsn(0), Lsn(0))))], "it waits, told so");
    assert_eq!(f.driver.serving(), None);
    assert_eq!(rows(&f.db.session("APP"), "SELECT COUNT(*) FROM T"), Err(Code::TransactionState));
}

/// Verifies: [DESIGN] RULES.md D3806, D3620. A replica's database whose
/// journal was lost, given its group's whole log from the first record
/// instead of a state, as a member recovering from a primary whose log
/// let nothing go is, is made anew in its directory then, its files given
/// up, and takes the log, holding its rows and serving reads.
#[test]
fn a_database_whose_log_was_lost_is_made_anew_for_the_whole_log() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let source = quiet_since_checkpoint(&fs, "/source");
    let node: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (f, kept) = lost_log(&node, &source);
    let group = Arc::new(MemoryLog::new());
    let writer = Database::new();
    let logged: Arc<dyn Log> = group.clone();
    writer.set_log(logged).unwrap();
    writer.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = writer.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    drop(s);
    let records: Vec<Result<(Lsn, Vec<u8>)>> = group.read_from(Lsn(0)).collect();
    let last = Standby::replay(&f.db, &mut records.into_iter()).unwrap();
    assert!(last > Lsn(0));
    assert!(!Standby::awaits_state(&f.db));
    assert_ne!(catalogs(&node), kept, "its files given up");
    assert!(!node.exists(&Path::new("/db").join(REMADE)).unwrap(), "the mark taken out");
    assert_eq!(rows(&f.db.session("APP"), "SELECT K FROM T"), Ok(vec!["1".to_owned()]));
}
