//! A database on a store whose commits a local journal acknowledges
//! (RULES.md D3592 to D3595). A commit is acknowledged once the journal
//! is synced, before the store holds it, and the store is brought up to
//! the journal by a flush. The tests crash the process before a flush and
//! at each change of one, refuse an opener without the journal, give the
//! journal up by its id, fence two openers, and restore the space in place
//! (RULES.md D3755).

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use turborel::backup::BackupTarget;
use turborel::backup::seed::RecoveryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::diagnostics::Event;
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::disk::store::{JournalOptions, StoreFileSystem, StoreOptions};
use turborel::error::{Code, SqlError, SqlState};
use turborel::log::Lsn;
use turborel::threads::JobPolicy;

use super::faults::FaultStore;
use super::{CACHE, base, fs_of, state, store_at};
use crate::common::{Kept, Scratch};

/// The most changes a flush makes here, past which a test fails.
const MOST: u64 = 400;
/// The longest the commits of `crashed` take, past which one waits on
/// the store rather than the journal and the test fails.
const ACK_LIMIT: Duration = Duration::from_secs(60);

/// A file system over `store` whose spaces' journals are in `journals`,
/// if it names a directory, giving up the journal `discard` names.
fn journaled(store: &Arc<dyn BackupTarget>, journals: Option<&Path>, discard: Option<&str>) -> Arc<dyn FileSystem> {
    let options = StoreOptions { cache_bytes: CACHE, local: Arc::new(OsFileSystem), budget: None };
    let journal = JournalOptions {
        dir: journals.map(Path::to_path_buf),
        fs: Arc::new(OsFileSystem),
        discard: discard.map(str::to_owned),
        bytes: 64 << 20,
    };
    Arc::new(StoreFileSystem::journaled(Arc::clone(store), options, Some(journal)).unwrap())
}

/// The database in `dir` of `fs`, its events kept in `kept` from before it
/// opens, its jobs run only when the test asks, or the error it opened with.
fn opening(fs: &Arc<dyn FileSystem>, dir: &Path, kept: &Kept) -> turborel::error::Result<Database> {
    let db = Database::new();
    db.register_engine(Box::new(crate::database::LockingEngine)).unwrap();
    crate::database::small_pool(&db, 32);
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.open_files(fs, dir, &OpenOptions::default())?;
    Ok(db)
}

/// `opening`, which must open.
fn open(fs: &Arc<dyn FileSystem>, dir: &Path) -> Database {
    opening(fs, dir, &Kept::default()).unwrap()
}

/// Brings `fs`'s store up to the journal of `dir`'s space.
fn flush(fs: &Arc<dyn FileSystem>, dir: &Path) -> turborel::error::Result<()> {
    fs.versions().unwrap().flush_journal(dir)
}

/// The id of the journal a refusal of SQLSTATE TBS02 names.
fn named(refused: &SqlError) -> String {
    assert_eq!((refused.code, refused.sqlstate()), (Code::Io, SqlState::JOURNAL_MISSING), "{refused}");
    let after = refused.msg.split("names the journal ").nth(1).unwrap();
    after.split_whitespace().next().unwrap().trim_end_matches(',').to_owned()
}

/// Row K of T added and committed by `db`.
fn added(db: &Database, k: i64) {
    let s = db.session("APP");
    s.run(&format!("INSERT INTO T VALUES ({k}, {k}, 'j')")).unwrap();
    s.commit().unwrap();
}

/// A database on `inner` at `dir`, its journals in `journals`, with T of
/// 200 rows flushed to the store, and one row more acknowledged by the
/// journal alone as the store dies, then the process. What T held
/// flushed, and what it held acknowledged.
fn crashed(inner: &Arc<dyn BackupTarget>, dir: &Path, journals: &Path) -> (Vec<String>, Vec<String>) {
    let faulty = FaultStore::new(Arc::clone(inner));
    let fs = journaled(&(Arc::clone(&faulty) as Arc<dyn BackupTarget>), Some(journals), None);
    let db = open(&fs, dir);
    base(&db, 200);
    flush(&fs, dir).unwrap();
    let flushed = state(&db);
    faulty.die_after(0);
    added(&db, 5_000);
    let acknowledged = state(&db);
    drop((db, fs));
    (flushed, acknowledged)
}

/// Verifies: [EXTENSION] RULES.md D3592, D3593. A commit acknowledged by
/// the journal alone, the store dead before any flush and the process
/// with it, returns at once and is held by the database the same journal
/// opens again, which replays it. An opener without the journal is refused with SQLCODE -915
/// and SQLSTATE TBS02, naming the journal, rather than open the store
/// without it, and so is one with another journal directory; neither
/// changes the store, so the journal still opens it.
#[test]
fn a_commit_the_journal_acknowledged_survives_a_crash_before_its_flush() {
    let scratch = Scratch::new("journal-crash");
    let inner = store_at(&scratch, "store");
    let (dir, journals) = (scratch.path("db"), scratch.path("journals"));
    let (sent, done) = channel();
    let (store, at, kept) = (Arc::clone(&inner), dir.clone(), journals.clone());
    std::thread::spawn(move || sent.send(crashed(&store, &at, &kept)).unwrap());
    let (flushed, acknowledged) = done.recv_timeout(ACK_LIMIT).expect("not waiting on the store");
    assert_ne!(flushed, acknowledged);
    let plain = opening(&fs_of(&inner), &dir, &Kept::default()).unwrap_err();
    let id = named(&plain);
    let elsewhere = opening(&journaled(&inner, Some(&scratch.path("other")), None), &dir, &Kept::default()).unwrap_err();
    assert_eq!(named(&elsewhere), id);
    let fs = journaled(&inner, Some(&journals), None);
    let again = open(&fs, &dir);
    assert_eq!(state(&again), acknowledged, "replayed from the journal");
    added(&again, 5_001);
    let more = state(&again);
    again.close().unwrap();
    drop((again, fs));
    let closed = open(&fs_of(&inner), &dir);
    assert_eq!(state(&closed), more, "a close leaves the store whole, naming no journal");
    closed.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3594. The journal given up by its id
/// lets an opener without it open the store as its newest manifest holds
/// it, without the commit the journal alone acknowledged, and tell
/// `journal_discarded` with the id once. A journal of another id given up
/// gives up nothing, and the opener is refused still.
#[test]
fn a_journal_given_up_opens_the_store_at_its_last_manifest() {
    let scratch = Scratch::new("journal-discard");
    let inner = store_at(&scratch, "store");
    let (dir, journals) = (scratch.path("db"), scratch.path("journals"));
    let (flushed, _) = crashed(&inner, &dir, &journals);
    let id = named(&opening(&fs_of(&inner), &dir, &Kept::default()).unwrap_err());
    let wrong = opening(&journaled(&inner, None, Some("0123")), &dir, &Kept::default()).unwrap_err();
    assert_eq!(named(&wrong), id);
    let kept = Kept::default();
    let db = opening(&journaled(&inner, None, Some(&id)), &dir, &kept).unwrap();
    assert_eq!(state(&db), flushed, "the newest manifest's");
    let told: Vec<String> =
        kept.events().into_iter().filter_map(|e| if let Event::JournalDiscarded(journal) = e { Some(journal) } else { None }).collect();
    assert_eq!(told, [id]);
    db.close().unwrap();
    drop(db);
    let journaled_again = open(&journaled(&inner, Some(&journals), None), &dir);
    assert_eq!(state(&journaled_again), flushed, "the journal given up is not replayed");
    journaled_again.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3595, D3541. Two openers of one space
/// with journals of their own: the second is refused with SQLSTATE TBS02,
/// and the first commits on, the second not having claimed the space. One
/// that gives the first's journal up claims it, and the first is fenced
/// at its next flush, and its commit after is refused.
#[test]
fn two_openers_with_journals_are_fenced() {
    let scratch = Scratch::new("journal-fence");
    let inner = store_at(&scratch, "store");
    let (dir, journals) = (scratch.path("db"), scratch.path("journals"));
    let first_fs = journaled(&inner, Some(&journals), None);
    let first = open(&first_fs, &dir);
    base(&first, 100);
    let other = opening(&journaled(&inner, Some(&scratch.path("other")), None), &dir, &Kept::default()).unwrap_err();
    let id = named(&other);
    added(&first, 7_000);
    flush(&first_fs, &dir).unwrap();
    let held = state(&first);
    let second = open(&journaled(&inner, Some(&scratch.path("other")), Some(&id)), &dir);
    assert_eq!(state(&second), held, "the first's flushed commits");
    added(&first, 7_001);
    assert!(flush(&first_fs, &dir).is_err(), "the first's flush finds the claim taken");
    let s = first.session("APP");
    s.run("INSERT INTO T VALUES (7002, 7002, 'j')").unwrap();
    assert!(s.commit().is_err(), "the first's commit is refused, its journal no longer its own");
    second.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3595, D1534. A newer opener in the same
/// process with the same journal directory takes the journal over from
/// the first, as the newest claimant takes the space, and holds the
/// commit the journal alone acknowledged. The first's commit after is
/// refused, so it appends to the journal no more.
#[test]
fn a_newer_opener_here_takes_the_journal_over() {
    let scratch = Scratch::new("journal-take-over");
    let inner = store_at(&scratch, "store");
    let (dir, journals) = (scratch.path("db"), scratch.path("journals"));
    let first = open(&journaled(&inner, Some(&journals), None), &dir);
    base(&first, 100);
    added(&first, 8_000);
    let acknowledged = state(&first);
    let second = open(&journaled(&inner, Some(&journals), None), &dir);
    assert_eq!(state(&second), acknowledged, "replayed from the journal taken over");
    let s = first.session("APP");
    s.run("INSERT INTO T VALUES (8001, 8001, 'j')").unwrap();
    assert!(s.commit().is_err(), "the first is fenced");
    added(&second, 8_002);
    let more = state(&second);
    second.close().unwrap();
    drop((s, first, second));
    let closed = open(&fs_of(&inner), &dir);
    assert_eq!(state(&closed), more);
    closed.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3592. A process that dies at any change
/// of a flush leaves the store and the journal holding every commit
/// acknowledged: the journal opens the database again holding them, as
/// the manifest put or the one before and the records after it give
/// them.
#[test]
fn a_crash_at_each_change_of_a_flush_is_replayed() {
    let scratch = Scratch::new("journal-flush-crash");
    let inner = store_at(&scratch, "store");
    let (dir, journals) = (scratch.path("db"), scratch.path("journals"));
    let db = open(&journaled(&inner, Some(&journals), None), &dir);
    base(&db, 200);
    db.close().unwrap();
    drop(db);
    for n in 0..MOST {
        let faulty = FaultStore::new(Arc::clone(&inner));
        let fs = journaled(&(Arc::clone(&faulty) as Arc<dyn BackupTarget>), Some(&journals), None);
        let db = open(&fs, &dir);
        added(&db, 10_000 + i64::try_from(n).unwrap());
        let acknowledged = state(&db);
        faulty.die_after(n);
        let done = flush(&fs, &dir).is_ok() && !faulty.died();
        drop((db, fs));
        let again = open(&journaled(&inner, Some(&journals), None), &dir);
        assert_eq!(state(&again), acknowledged, "died at change {n} of the flush");
        again.close().unwrap();
        if done {
            return;
        }
    }
    panic!("a flush made more than {MOST} changes");
}

/// Verifies: [EXTENSION] RULES.md D3752, D3755. A space whose commits a
/// journal acknowledges is restored in place as of a point before a commit
/// the journal alone acknowledged. The decision ends the journal before
/// its intent is put, so the space then names none, and the process dying
/// at once, an opener with no journal finishes the restore after the
/// crash, not refused for want of the journal, its records ending at the
/// point, and the intent then goes.
#[test]
fn a_restore_in_place_ends_the_journal_as_it_is_decided() {
    let scratch = Scratch::new("journal-in-place");
    let inner = store_at(&scratch, "store");
    let (dir, journals) = (scratch.path("db"), scratch.path("journals"));
    let fs = journaled(&inner, Some(&journals), None);
    let db = open(&fs, &dir);
    base(&db, 200);
    db.checkpoint().unwrap();
    let point = db.create_restore_point("BEFORE").unwrap();
    added(&db, 5_000);
    let decided = db.begin_restore_in_place(&RecoveryTarget::Position(point), (Lsn(u64::MAX), &[]), &|_| Ok(())).unwrap();
    assert!(decided.branch <= point, "{decided:?}");
    assert!(!fs.versions().unwrap().journaling(&dir), "the journal ended as the restore was decided");
    drop((db, fs));

    let finishing = Database::new();
    finishing.set_job_policy(JobPolicy::Manual).unwrap();
    let plain = fs_of(&inner);
    let (_, _, intent) = finishing.finish_restore_in_place(&plain, &dir, Lsn(0)).unwrap();
    assert_eq!(intent.branch, decided.branch.0, "the records end at the point");
    let versions = plain.versions().unwrap();
    versions.end_restore_in_place(&dir).unwrap();
    assert!(versions.restore_intent(&dir).unwrap().is_none());
}
