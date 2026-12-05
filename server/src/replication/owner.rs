//! \[DESIGN\] An owner recovery staged in a member's directory, taken up by
//! its node (RULES.md D2910 to D2913). `turboreld user recover` wrote the
//! owner's new verifier there while the member was stopped
//! (`replication/staged.rs`). The node, as it starts, first notes the
//! verifier its own database holds for the owner, the one lost, beside the
//! new one. Its database is then opened from its own files and journal and
//! not yet joined to its group, so it holds what it held as it stopped,
//! and a change of the owner's password the group logged meanwhile is not
//! yet applied (RULES.md D3560). Then it asks the primary of the view it knows to log the
//! change, in a frame of its own on the links the consensus's frames take,
//! which never reaches the consensus, as the asks of `wholes.rs` are. A
//! node that is the primary itself logs it at once.
//!
//! The primary sets the owner's verifier to the new one only while it is
//! still the one the member noted. The change is logged as any change of
//! a user is, so every member applies it, a member stopped meanwhile as it
//! catches up. The node asks again, as a frame may be lost and a primary
//! change before it answers, each wait doubling as in `wholes.rs`, until
//! its own database holds the new verifier for the owner, which is told as
//! `owner_recovered`. If its database holds another, the owner's password
//! was changed past the one noted, and the request is dropped, told as
//! `owner_recovery_superseded`. Either way the request is removed, so it
//! is never asked again. A request asked again after a crash, its change
//! logged and the owner's password changed since, is refused by the
//! primary for that reason, and so never undoes the later change.
//!
//! Each step is kept as the recovery's outcome (`outcome.rs`), ASKED as
//! the node first asks and RECOVERED or SUPERSEDED before the request is
//! removed, and shown in INFORMATION_SCHEMA.OWNER_RECOVERY.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use turborel::bytes::{Put, Reader};
use turborel::db::Database;
use turborel::diagnostics::{Event, ReplicaChange};
use turborel::disk::io::FileSystem;
use turborel::error::Result;
use turborel_replication::{Driver, Transport};

use super::net::TcpTransport;
use super::outcome::{Outcome, OwnerRecovery, Shown, State};
use super::shown::Links;
use super::staged::{self, OWNER_RECOVERY_REQUEST, Staged};
use super::wholes::Asks;

/// \[DESIGN\] The tag of an ask, as the registry of the links' tags names
/// it (RULES.md D1680).
pub(super) const OWNER_RECOVERY_TAG: u8 = turborel_replication::capabilities::tags::OWNER_RECOVERY;
/// What an ask's fields are called in errors.
const ASK: &str = "owner recovery ask";

/// The ask that the owner's verifier `expected` be replaced by `verifier`:
/// the tag, then each.
pub(super) fn frame(expected: &[u8], verifier: &[u8]) -> Vec<u8> {
    let mut frame = vec![OWNER_RECOVERY_TAG];
    frame.put_bytes(expected);
    frame.put_bytes(verifier);
    frame
}

/// The verifiers of the ask `frame`, if it is one whole.
pub(super) fn read(frame: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (&tag, rest) = frame.split_first()?;
    if tag != OWNER_RECOVERY_TAG {
        return None;
    }
    let mut r = Reader::new(rest, ASK);
    let expected = r.bytes().ok()?.to_vec();
    let verifier = r.bytes().ok()?.to_vec();
    r.finish().ok()?;
    Some((expected, verifier))
}

/// Has `db`, a primary, answer the ask, on a blocking thread, as making
/// the change waits for the group to commit it. An ask that fails is made
/// again.
pub(super) fn answer(db: &Database, ask: (Vec<u8>, Vec<u8>)) {
    let db = db.clone();
    drop(tokio::task::spawn_blocking(move || replaced(&db, &ask)));
}

/// \[DESIGN\] Sets the verifier of `db`'s owner to `verifier` if it is
/// `expected` still (RULES.md D2912). A database serving as no primary
/// refuses the change (SQLCODE -917). The look and the change are two
/// steps, and a change of the owner's verifier logged between them stands,
/// as the next ask, made of the verifier now held, sees it changed past
/// the one noted.
fn replaced(db: &Database, (expected, verifier): &(Vec<u8>, Vec<u8>)) -> Result<()> {
    let Some(owner) = db.owner()? else { return Ok(()) };
    if db.verifier(&owner)?.unwrap_or_default() == *expected {
        db.set_verifier(&owner, verifier)?;
    }
    Ok(())
}

/// What a node does next of its request.
enum Next {
    /// Nothing, as none is staged, or it was done or dropped.
    Done,
    /// Ask that the first verifier be replaced by the second.
    Ask(Vec<u8>, Vec<u8>),
}

/// What the node of `db`, its directory `dir`, does next of the request
/// staged there, as the module's documentation tells, keeping each step
/// in `shown`. A database opened again in place shows meanwhile the state
/// it was before its files were opened, which has no users, so a look
/// that began or ran while it was opened again decides nothing and is
/// refused, to be made again (RULES.md D1427, D3451).
///
/// # Errors
///
/// SQLCODE -919 if the database was or is being opened again during the
/// look; as the request cannot be read or kept.
fn next(db: &Database, (fs, dir): (&Arc<dyn FileSystem>, &PathBuf), shown: &Shown) -> Result<Next> {
    let Some(staged) = staged::staged_owner_recovery(fs, dir)? else { return Ok(Next::Done) };
    let service = db.login_service()?;
    let owner = db.owner()?;
    let held = match &owner {
        Some(owner) => db.verifier(owner)?.unwrap_or_default(),
        None => Vec::new(),
    };
    db.refuse_reopened_since(service)?;
    if owner.is_none() {
        return Ok(Next::Done);
    }
    // Noted as the node started (`note`), so a request noting none is of
    // a database that held no owner then.
    let expected = staged.expected.clone().unwrap_or_default();
    if held == staged.verifier || held != expected {
        let recovered = held == staged.verifier;
        let (state, lsn) = if recovered { (State::Recovered, db.applied_position()?) } else { (State::Superseded, None) };
        stepped(shown, (fs, dir), state, lsn)?;
        staged::remove(fs, dir, OWNER_RECOVERY_REQUEST)?;
        let change = if recovered { ReplicaChange::OwnerRecovered } else { ReplicaChange::OwnerRecoverySuperseded };
        db.tell(&Event::Replica { change });
        return Ok(Next::Done);
    }
    stepped(shown, (fs, dir), State::Asked, None)?;
    Ok(Next::Ask(expected, staged.verifier))
}

/// \[DESIGN\] Notes beside the owner recovery staged in `dir`, if one is
/// and it notes none yet, the verifier `db` holds for the owner, none if
/// it has no owner (RULES.md D2912, D3560). The node calls it as it
/// starts, before its database is joined to the group, so the verifier is
/// the one the member held as it stopped, the one lost. A change of the
/// owner's password the group logged while the member was stopped is
/// applied only as it catches up, after, and so supersedes the request.
/// One noted already, as by an earlier start, is kept.
///
/// # Errors
///
/// SQLCODE -915 or -916 if the request cannot be read or written again.
pub(super) fn note(db: &Database, (fs, dir): (&Arc<dyn FileSystem>, &Path)) -> Result<()> {
    let Some(staged) = staged::staged_owner_recovery(fs, dir)? else { return Ok(()) };
    if staged.expected.is_some() {
        return Ok(());
    }
    let held = match db.owner()? {
        Some(owner) => db.verifier(&owner)?.unwrap_or_default(),
        None => Vec::new(),
    };
    staged::restage_owner_recovery(fs, dir, &Staged { expected: Some(held), ..staged })
}

/// Keeps in `shown`, and in `dir`, that the recovery stands at `state`,
/// at `lsn`, unless it is kept so already, as after a crash before the
/// request was removed. One staged with no outcome kept, as by a crash
/// before the command kept it, is shown staged at no known time.
fn stepped(shown: &Shown, place: (&Arc<dyn FileSystem>, &PathBuf), state: State, lsn: Option<u64>) -> Result<()> {
    let now = shown.get().unwrap_or(Outcome { state: State::Staged, staged: None, ended: None, lsn: None });
    if now.state == state {
        return Ok(());
    }
    shown.set((place.0, place.1), now.moved(state, lsn))
}

/// \[DESIGN\] Registers INFORMATION_SCHEMA.OWNER_RECOVERY of the outcome
/// kept in `dir`, and runs the node's asks of the owner recovery staged
/// there, if one is, on `runtime`, each tick of `tick`, its first wait
/// `first`, as the module's documentation tells. A look that fails, as of
/// a disk that fails or a reopen in place it overlapped, is made again at
/// the next tick.
///
/// # Errors
///
/// SQLCODE -915 or -916 if the request or the outcome cannot be read, or
/// as the table is not registered.
pub(super) fn ask(
    runtime: &Handle,
    (db, dir): (Database, PathBuf),
    (transport, links, driver): (Arc<TcpTransport>, Arc<Links>, Arc<Driver>),
    (tick, first): (Duration, Duration),
) -> Result<Option<JoinHandle<()>>> {
    let fs = db.file_system()?;
    let shown = Arc::new(Shown::of(super::outcome::kept(&fs, &dir)?));
    db.register_system_table(Box::new(OwnerRecovery(Arc::clone(&shown))))?;
    if staged::staged_owner_recovery(&fs, &dir)?.is_none() {
        return Ok(None);
    }
    Ok(Some(runtime.spawn(async move {
        let mut asks = Asks::new(first);
        loop {
            tokio::time::sleep(tick).await;
            let (expected, verifier) = match next(&db, (&fs, &dir), &shown) {
                Ok(Next::Done) => return,
                Ok(Next::Ask(expected, verifier)) => (expected, verifier),
                Err(_) => continue,
            };
            let primary = links.view().map(|(_, primary)| primary).filter(|_| driver.failed().is_none());
            let Some(to) = primary.filter(|_| asks.due(Instant::now(), primary, true)) else { continue };
            if to == transport.me() {
                answer(&db, (expected, verifier));
            } else {
                // A frame not sent is asked again.
                drop(transport.send(to, &frame(&expected, &verifier)));
            }
        }
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2913. An ask reads back as the two
    /// verifiers it names, and a frame of another tag, cut short or with
    /// bytes past its end is no ask, so it goes on to the consensus.
    #[test]
    fn an_owner_recovery_ask_is_read_back() {
        let ask = frame(b"lost", b"new");
        assert_eq!(read(&ask), Some((b"lost".to_vec(), b"new".to_vec())));
        let mut other = ask.clone();
        other[0] = 15;
        let mut short = ask.clone();
        short.pop();
        let mut long = ask.clone();
        long.push(0);
        for (bytes, what) in
            [(other, "another tag"), (short, "cut short"), (long, "past its end"), (vec![OWNER_RECOVERY_TAG], "the tag alone")]
        {
            assert_eq!(read(&bytes), None, "{what}");
        }
    }

    /// A database kept nowhere whose owner, ANN, has the verifier `old`.
    fn owned() -> Database {
        let db = Database::new();
        db.create_user("ANN", b"old").unwrap();
        db
    }

    /// Verifies: [DESIGN] RULES.md D2912. The primary replaces the owner's
    /// verifier only while it is the one the member noted. An ask whose
    /// noted verifier is gone, as the owner set another since, changes
    /// nothing, so an ask made again never undoes a later change.
    #[test]
    fn a_recovery_replaces_only_the_noted_verifier() {
        let db = owned();
        replaced(&db, &(b"other".to_vec(), b"new".to_vec())).unwrap();
        assert_eq!(db.verifier("ANN").unwrap().unwrap(), b"old", "another noted");
        replaced(&db, &(b"old".to_vec(), b"new".to_vec())).unwrap();
        assert_eq!(db.verifier("ANN").unwrap().unwrap(), b"new");
        db.set_verifier("ANN", b"later").unwrap();
        replaced(&db, &(b"old".to_vec(), b"new".to_vec())).unwrap();
        assert_eq!(db.verifier("ANN").unwrap().unwrap(), b"later", "asked again after a later change");
    }

    /// A directory for a request, its scratch kept with it.
    fn place(name: &str) -> (turborel_test_support::Scratch, Arc<dyn FileSystem>, PathBuf) {
        let scratch = turborel_test_support::Scratch::new(name);
        let dir = scratch.dir.clone();
        (scratch, Arc::new(turborel::disk::io::OsFileSystem), dir)
    }

    /// The state `shown` shows, and the one its file in `dir` keeps.
    fn states(shown: &Shown, (fs, dir): (&Arc<dyn FileSystem>, &PathBuf)) -> (Option<State>, Option<State>) {
        (shown.get().map(|o| o.state), super::super::outcome::kept(fs, dir).unwrap().map(|o| o.state))
    }

    /// Verifies: [DESIGN] RULES.md D2912, D2913, D3271, D3272, D3560. A
    /// node starting notes the owner's verifier beside the request, and its
    /// first look asks, kept as ASKED in memory and in its file; its next
    /// asks the same though the owner's changed meanwhile to the new one,
    /// which then keeps RECOVERED, ended, and removes the request. With
    /// none staged there is nothing to note or do.
    #[test]
    fn a_node_notes_asks_and_removes_its_request() {
        let (_scratch, fs, dir) = place("owner-recovery-next");
        let (db, shown) = (owned(), Shown::default());
        note(&db, (&fs, &dir)).unwrap();
        assert!(staged::staged_owner_recovery(&fs, &dir).unwrap().is_none(), "none noted");
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Done), "none staged");
        staged::stage_owner_recovery(&fs, &dir, b"new").unwrap();
        note(&db, (&fs, &dir)).unwrap();
        let Next::Ask(expected, verifier) = next(&db, (&fs, &dir), &shown).unwrap() else { panic!("an ask") };
        assert_eq!((expected.as_slice(), verifier.as_slice()), (b"old".as_slice(), b"new".as_slice()));
        assert_eq!(staged::staged_owner_recovery(&fs, &dir).unwrap().unwrap().expected.unwrap(), b"old", "noted");
        assert_eq!(states(&shown, (&fs, &dir)), (Some(State::Asked), Some(State::Asked)), "asked, kept");
        db.set_verifier("ANN", b"new").unwrap();
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Done));
        assert!(staged::staged_owner_recovery(&fs, &dir).unwrap().is_none(), "removed once done");
        assert_eq!(states(&shown, (&fs, &dir)), (Some(State::Recovered), Some(State::Recovered)));
        assert!(shown.get().unwrap().ended.is_some(), "ended");
    }

    /// Verifies: [DESIGN] RULES.md D2912, D2913, D3271, D3272. A request
    /// whose noted verifier was replaced by another is removed unasked, kept
    /// as SUPERSEDED in memory and in its file, and the other verifier
    /// stands.
    #[test]
    fn a_request_superseded_is_dropped_and_kept_so() {
        let (_scratch, fs, dir) = place("owner-recovery-superseded");
        let (db, shown) = (owned(), Shown::default());
        staged::stage_owner_recovery(&fs, &dir, b"newer").unwrap();
        note(&db, (&fs, &dir)).unwrap();
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Ask(..)), "noted old");
        db.set_verifier("ANN", b"another").unwrap();
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Done));
        assert!(staged::staged_owner_recovery(&fs, &dir).unwrap().is_none(), "removed, superseded");
        assert_eq!(states(&shown, (&fs, &dir)), (Some(State::Superseded), Some(State::Superseded)));
        assert_eq!(db.verifier("ANN").unwrap().unwrap(), b"another");
    }

    /// Verifies: [DESIGN] RULES.md D2912, D3560. A node starting notes the
    /// verifier its database holds for the owner as it stopped, and keeps
    /// one noted already, as on a later start. A password the group set
    /// while the member was stopped, applied as it catches up after the
    /// note, supersedes the request at the first look, which asks nothing.
    /// A database with no owner as it starts notes none held. Regression
    /// test (R-TEST-7): the verifier was noted at the node's first look, a
    /// tick after it started, so a member that caught up first noted the
    /// password the group set meanwhile, and its staged one replaced it.
    #[test]
    fn a_node_notes_as_it_starts_so_a_later_password_supersedes() {
        let (_scratch, fs, dir) = place("owner-recovery-note");
        let (db, shown) = (owned(), Shown::default());
        staged::stage_owner_recovery(&fs, &dir, b"staged").unwrap();
        note(&db, (&fs, &dir)).unwrap();
        let noted = || staged::staged_owner_recovery(&fs, &dir).unwrap().unwrap().expected;
        assert_eq!(noted(), Some(b"old".to_vec()), "noted as it starts");
        db.set_verifier("ANN", b"changed").unwrap();
        note(&db, (&fs, &dir)).unwrap();
        assert_eq!(noted(), Some(b"old".to_vec()), "one noted is kept");
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Done), "asks nothing");
        assert_eq!(states(&shown, (&fs, &dir)), (Some(State::Superseded), Some(State::Superseded)));
        assert_eq!(db.verifier("ANN").unwrap().unwrap(), b"changed", "the later password stands");

        let ownerless = Database::new();
        staged::stage_owner_recovery(&fs, &dir, b"staged").unwrap();
        note(&ownerless, (&fs, &dir)).unwrap();
        assert_eq!(noted(), Some(Vec::new()), "none held");
    }

    /// A log storage giving `log`, a primary's, whose next open once
    /// `armed` tells it has begun and waits to be let go. A reopen in place
    /// is so held while it runs.
    struct Holding {
        log: Arc<turborel::log::MemoryLog>,
        armed: Arc<std::sync::atomic::AtomicBool>,
        begun: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
        let_go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Holding {
        /// The log, once let go if this open is the one armed.
        fn held(&self) -> Arc<dyn turborel::log::Log> {
            if self.armed.swap(false, std::sync::atomic::Ordering::AcqRel) {
                self.begun.lock().unwrap().send(()).unwrap();
                self.let_go.lock().unwrap().recv_timeout(Duration::from_secs(30)).unwrap();
            }
            let log: Arc<dyn turborel::log::Log> = Arc::<turborel::log::MemoryLog>::clone(&self.log);
            log
        }
    }

    impl turborel::db::LogStorage for Holding {
        fn name(&self) -> &'static str {
            "holding"
        }
        fn open(&self, _place: &turborel::db::StorePlace<'_>) -> Result<Option<turborel::db::OpenedLog>> {
            Ok(Some(turborel::db::OpenedLog { log: self.held(), cut: 0_u64 }))
        }
        fn exists(&self, _place: &turborel::db::StorePlace<'_>) -> Result<bool> {
            Ok(false)
        }
        fn create(&self, _place: &turborel::db::StorePlace<'_>) -> Result<Arc<dyn turborel::log::Log>> {
            Ok(self.held())
        }
    }

    /// Verifies: [DESIGN] RULES.md D1427, D2913, D3451. A node's look at
    /// its request while its database, a backup's, is opened again in place
    /// is refused as one to make again (SQLSTATE 08T02), though the
    /// database then shows no owner. The request stays staged and ASKED,
    /// and once the database is open the next look asks again. Regression
    /// test (R-TEST-7): the look read the state a reopen begins from, which
    /// has no users, took it for a database with no owner and was done, so
    /// the node never asked again nor saw the owner's password changed past
    /// the one it noted, and its outcome stayed ASKED.
    #[test]
    fn a_look_during_a_reopen_decides_nothing() {
        use turborel::db::Standby;
        use turborel::log::Log;
        let (_scratch, fs, dir) = place("owner-recovery-reopen");
        let log = Arc::new(turborel::log::MemoryLog::new());
        let primary = Database::new();
        let given: Arc<dyn Log> = Arc::<turborel::log::MemoryLog>::clone(&log);
        primary.set_log(given).unwrap();
        primary.create_user("ANN", b"old").unwrap();
        let (begun, reopen_started) = std::sync::mpsc::channel();
        let (let_go, waiting) = std::sync::mpsc::channel();
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let holding = Holding { log: Arc::clone(&log), armed: Arc::clone(&armed), begun: begun.into(), let_go: waiting.into() };
        let db = Database::new();
        db.set_setting("JOBS.POLICY", &turborel::value::Value::Char("MANUAL".into())).unwrap();
        db.set_log_storage(Box::new(holding)).unwrap();
        let files: Arc<dyn FileSystem> = Arc::new(turborel::disk::memory::MemoryFileSystem::new());
        let holds = db.open_following(&files, std::path::Path::new("/db"), &turborel::db::OpenOptions::default()).unwrap();
        let records: Vec<_> = log.read_from(turborel::log::Lsn(holds.0 + 1_u64)).collect();
        Standby::replay(&db, &mut records.into_iter()).unwrap();
        db.checkpoint().unwrap();
        let shown = Shown::default();
        staged::stage_owner_recovery(&fs, &dir, b"new").unwrap();
        note(&db, (&fs, &dir)).unwrap();
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Ask(..)), "noted old, asks");

        armed.store(true, std::sync::atomic::Ordering::Release);
        let reopening = db.clone();
        let reopen = std::thread::spawn(move || {
            reopening.depose().unwrap();
            reopening.reopen().unwrap();
        });
        reopen_started.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(db.owner().unwrap(), None, "the state a reopen begins from has no owner");
        let looked = next(&db, (&fs, &dir), &shown);
        assert_eq!(looked.err().and_then(|e| e.state), Some(turborel::error::SqlState::REOPENING), "made again");
        assert!(staged::staged_owner_recovery(&fs, &dir).unwrap().is_some(), "still staged");
        assert_eq!(states(&shown, (&fs, &dir)), (Some(State::Asked), Some(State::Asked)), "still asked");
        let_go.send(()).unwrap();
        reopen.join().unwrap();
        assert!(matches!(next(&db, (&fs, &dir), &shown).unwrap(), Next::Ask(..)), "asks again once open");
    }
}
