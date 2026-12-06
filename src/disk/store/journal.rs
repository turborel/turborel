//! \[EXTENSION\] A local journal that acknowledges a space's commits
//! (RULES.md D3592 to D3595). With STORAGE.JOURNAL naming a directory, a
//! sync of a file of a store's space appends what was written since to the
//! space's journal there, a file log on the local disk (`log/file.rs`),
//! syncs it and returns. The chunks and the next manifest are put later,
//! by the database's job `turborel-journal`, every STORAGE.JOURNAL_FLUSH_MS
//! or once the journal holds STORAGE.JOURNAL_BYTES past what the store
//! holds. So a commit waits for one local sync, not for the store's puts.
//!
//! Each space has a journal of its own, in a directory of STORAGE.JOURNAL
//! named by the space, with a lock, the journal's id and its log. The id
//! is a random UUID given as the journal is made. Every manifest put while
//! the journal acknowledges the space's commits requires the feature
//! `STORE_JOURNALED` and names the id and the position of the journal it
//! covers, every record before it (`manifest.rs`). An opener of the space
//! takes the journal that manifest names, locked, and replays its records
//! from that position. One without it is refused with SQLSTATE TBS02
//! rather than open the space without the commits the journal holds, until
//! the journal is given up by name (`JournalOptions::discard`,
//! `turboreld --discard-journal`). A journal no newest manifest names was
//! given up, or never named, and is cleared as the space is claimed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::manifest::Mark;
use crate::disk::io::{Durability, FileLock, FileSystem, OpenMode};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::hash::xxhash::{Xxh3Hash, xxh3_64};
use crate::log::{FileLog, FileLogOptions, Log, Lsn, Records};
use crate::sync::lock;

mod records;

pub(crate) use records::{Names, Record, Write};

/// The lock of a space's journal, in its directory.
const LOCK: &str = "lock";
/// The file of a journal's id, in its directory.
const ID: &str = "id";
/// The directory of a journal's log, in its directory.
const LOG: &str = "log";

/// \[EXTENSION\] How a store's file system keeps its spaces' journals
/// (RULES.md D3592).
#[derive(Clone)]
pub struct JournalOptions {
    /// The directory of the journals, STORAGE.JOURNAL, if it names one.
    pub dir: Option<PathBuf>,
    /// The file system it is on, the local disk's.
    pub fs: Arc<dyn FileSystem>,
    /// The id of a journal given up, whose space is opened as its newest
    /// manifest holds it, without the commits the journal acknowledged
    /// since (RULES.md D3594). None gives up none.
    pub discard: Option<String>,
    /// The bytes a journal holds past what the store holds before its
    /// flush is asked for, STORAGE.JOURNAL_BYTES.
    pub bytes: u64,
}

/// \[EXTENSION\] A space's journal, open and locked.
pub(crate) struct Journal {
    /// Its id.
    pub(crate) id: String,
    log: FileLog,
    /// Its directory.
    dir: PathBuf,
    fs: Arc<dyn FileSystem>,
    /// The last record appended, which a sync makes durable with every one
    /// before.
    last: Mutex<Option<Lsn>>,
    /// The space's names as last appended, so they are appended again only
    /// once they change.
    pub(crate) names: Mutex<Option<Names>>,
    /// The lock of its directory, which a journal taken over from it in
    /// this process shares.
    lock: Arc<FileLock>,
}

/// A journal a space of this process holds, and that space's fence.
type Held = (std::sync::Weak<Journal>, Arc<AtomicBool>);

/// \[DESIGN\] The journals the spaces of this process hold, by their
/// directories (RULES.md D3595). A lock of the system is the process's,
/// so a newer claim here takes a journal over from the older, fencing it,
/// as the newest claimant of a store's space takes it (D1534). Another
/// process is refused by the lock.
static HELD: Mutex<BTreeMap<PathBuf, Held>> = Mutex::new(BTreeMap::new());

/// Marks `journal` held by the space whose fence is `fenced`.
///
/// # Errors
///
/// SQLCODE -901 if the list of journals held is poisoned.
pub(crate) fn hold(journal: &Arc<Journal>, fenced: &Arc<AtomicBool>) -> Result<()> {
    let mut held = lock(&HELD)?;
    held.retain(|_, (j, _)| j.strong_count() > 0);
    held.insert(journal.dir.clone(), (Arc::downgrade(journal), Arc::clone(fenced)));
    Ok(())
}

/// The journal in `here` a space of this process holds, if one does. That
/// space is fenced, so it appends no more.
fn taken_over(here: &Path) -> Result<Option<Arc<Journal>>> {
    let held = lock(&HELD)?;
    let Some((journal, fenced)) = held.get(here) else { return Ok(None) };
    let Some(journal) = journal.upgrade() else { return Ok(None) };
    fenced.store(true, Ordering::Release);
    Ok(Some(journal))
}

/// What a claim of a space found of its journal.
#[derive(Default)]
pub(crate) struct Taken {
    /// The journal acknowledging the space's commits, if one does.
    pub(crate) journal: Option<Arc<Journal>>,
    /// The mark the claim's manifest carries.
    pub(crate) mark: Option<Mark>,
    /// The position its records are replayed from, if any are.
    pub(crate) replay: Option<u64>,
    /// The id of the journal given up, if the claim gave one up.
    pub(crate) discarded: Option<String>,
}

/// The options of a journal's log. A segment is the default's, which a
/// journal flushed at STORAGE.JOURNAL_BYTES' default fills once between
/// flushes, so each flush lets go of the segments before it.
fn log_options() -> FileLogOptions {
    FileLogOptions { durability: Durability::Data, ..FileLogOptions::default() }
}

/// The directory of the journal of space `name` in `journals`, named by
/// the space's name's XXH3-64, so any name of the store's is a name of one
/// directory.
fn journal_dir(journals: &Path, name: &str) -> PathBuf {
    journals.join(format!("{:016x}", xxh3_64(name.as_bytes())))
}

/// \[EXTENSION\] The refusal of an opener of the space at `dir` whose
/// newest manifest names journal `mark`, which it has not (SQLCODE -915,
/// SQLSTATE TBS02, RULES.md D3593).
pub(crate) fn missing(dir: &Path, mark: &Mark) -> SqlError {
    SqlError::new(
        Code::Io,
        format!(
            "[EXTENSION] RULES.md D3593: {}'s newest manifest names the journal {}, which holds commits acknowledged since, and this opener has it not: set STORAGE.JOURNAL to the directory that holds it, or give it up with turboreld --discard-journal {}",
            dir.display(),
            mark.id,
            mark.id
        ),
    )
    .with_state(SqlState::JOURNAL_MISSING)
}

/// The id of the journal in `here`, if one is there.
fn read_id(fs: &dyn FileSystem, here: &Path) -> Result<Option<String>> {
    let path = here.join(ID);
    if !fs.exists(&path)? {
        return Ok(None);
    }
    let file = fs.open(&path, OpenMode::ReadOnly)?;
    let mut bytes = vec![0; usize::try_from(file.size()?).unwrap_or(0)];
    let read = file.read_at(&mut bytes, 0)?;
    bytes.truncate(read);
    Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned()))
}

/// Removes the journal in `here`, its id first, so a removal cut short
/// leaves no journal an opener takes.
fn clear(fs: &dyn FileSystem, here: &Path) -> Result<()> {
    let (id, log) = (here.join(ID), here.join(LOG));
    if fs.exists(&id)? {
        fs.remove(&id)?;
        fs.sync_dir(here)?;
    }
    if fs.exists(&log)? {
        fs.remove_tree(&log)?;
    }
    Ok(())
}

impl Journal {
    /// A new journal in `here`, locked by `held`, its log made before its
    /// id, so one cut short is no journal and is cleared.
    fn create(options: &JournalOptions, here: PathBuf, held: Arc<FileLock>) -> Result<Journal> {
        let id = crate::plugin::package::hex(&crate::value::types::uuid::generate::random_id());
        let log = FileLog::create(Arc::clone(&options.fs), &here.join(LOG), Arc::new(Xxh3Hash), log_options())?;
        let file = options.fs.open(&here.join(ID), OpenMode::CreateNew)?;
        file.write_all_at(id.as_bytes(), 0)?;
        file.sync(Durability::Full)?;
        options.fs.sync_dir(&here)?;
        Ok(Journal { id, log, dir: here, fs: Arc::clone(&options.fs), last: Mutex::new(None), names: Mutex::new(None), lock: held })
    }

    /// The journal `id` in `here`, locked by `held`.
    fn open(options: &JournalOptions, here: PathBuf, id: String, held: Arc<FileLock>) -> Result<Journal> {
        let (log, _) = FileLog::open(Arc::clone(&options.fs), &here.join(LOG), &[Arc::new(Xxh3Hash)], &[], log_options())?;
        Ok(Journal { id, log, dir: here, fs: Arc::clone(&options.fs), last: Mutex::new(None), names: Mutex::new(None), lock: held })
    }

    /// Appends `record`, and its position.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be written.
    pub(crate) fn append(&self, record: &Record) -> Result<Lsn> {
        let at = self.log.append(&record.encode())?;
        let mut last = lock(&self.last)?;
        *last = Some(last.map_or(at, |l| l.max(at)));
        Ok(at)
    }

    /// Makes every record appended durable.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the sync fails, and every later one then.
    pub(crate) fn sync(&self) -> Result<()> {
        let last = *lock(&self.last)?;
        last.map_or(Ok(()), |at| self.log.sync(at))
    }

    /// The position after its last record.
    pub(crate) fn end(&self) -> u64 {
        self.log.end().0
    }

    /// The bytes of its records from `covered`, what the store holds not.
    pub(crate) fn held(&self, covered: u64) -> u64 {
        self.log.bytes_between(Lsn(covered), self.log.end())
    }

    /// Its records from `from`.
    pub(crate) fn records_from(&self, from: u64) -> Records<'_> {
        self.log.read_from(Lsn(from))
    }

    /// Lets go of its records before `covered`, which a manifest holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if they cannot be removed.
    pub(crate) fn covered(&self, covered: u64) -> Result<()> {
        self.log.truncate_before(Lsn(covered))
    }

    /// Removes it, once the store holds all it held and the newest
    /// manifest names it no more. It is removed only if nothing else holds
    /// it, and a journal left is cleared as its space is next claimed.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be removed.
    pub(crate) fn retire(journal: Arc<Journal>) -> Result<()> {
        let Ok(journal) = Arc::try_unwrap(journal) else { return Ok(()) };
        let Journal { log, dir, fs, lock: held, .. } = journal;
        drop(log);
        clear(&*fs, &dir)?;
        drop(held);
        Ok(())
    }
}

/// What the claim of space `name`, of directory `dir`, takes of its
/// journal, its newest manifest naming `found`, as the module says.
///
/// # Errors
///
/// SQLCODE -915, SQLSTATE TBS02, if the manifest names a journal this
/// opener has not and does not give up; -915 if the journal is locked by
/// another opener, or cannot be read or made. A journal a space of this
/// process holds is taken over from it, fencing it.
pub(crate) fn take(options: Option<&JournalOptions>, (name, dir): (&str, &Path), found: Option<&Mark>) -> Result<Taken> {
    let given_up = |mark: &Mark| options.and_then(|o| o.discard.as_deref()) == Some(mark.id.as_str());
    let Some((options, journals)) = options.and_then(|o| o.dir.as_deref().map(|d| (o, d))) else {
        return match found {
            None => Ok(Taken::default()),
            Some(mark) if given_up(mark) => Ok(Taken { discarded: Some(mark.id.clone()), ..Taken::default() }),
            Some(mark) => Err(missing(dir, mark)),
        };
    };
    let here = journal_dir(journals, name);
    let prior = taken_over(&here)?;
    if let (Some(journal), Some(mark)) = (&prior, found)
        && journal.id == mark.id
    {
        return Ok(Taken { journal: Some(Arc::clone(journal)), mark: Some(mark.clone()), replay: Some(mark.covered), discarded: None });
    }
    options.fs.create_dir_durably(&here)?;
    let locked = match prior {
        Some(journal) => Arc::clone(&journal.lock),
        None => Arc::new(options.fs.lock(&here.join(LOCK))?),
    };
    let local = read_id(&*options.fs, &here)?;
    if let Some(mark) = found.filter(|m| local.as_deref() == Some(m.id.as_str())) {
        let journal = Journal::open(options, here, mark.id.clone(), locked)?;
        return Ok(Taken { journal: Some(Arc::new(journal)), mark: Some(mark.clone()), replay: Some(mark.covered), discarded: None });
    }
    if let Some(mark) = found.filter(|m| !given_up(m)) {
        return Err(missing(dir, mark));
    }
    clear(&*options.fs, &here)?;
    let journal = Journal::create(options, here, locked)?;
    let mark = Mark { id: journal.id.clone(), covered: journal.end() };
    Ok(Taken { journal: Some(Arc::new(journal)), mark: Some(mark), replay: None, discarded: found.map(|m| m.id.clone()) })
}
