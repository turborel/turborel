//! \[DESIGN\] Checkpoints (RULES.md D25). A checkpoint lets a database
//! kept in a directory recover from a point near its log's end, and lets
//! the log be truncated behind that point.
//!
//! A checkpoint shuts the gate (`sync::Gate`), which every change it
//! writes takes. So no row change, commit, undo, collection or definition
//! is half done. With the gate shut, it
//!
//! 1. takes the log's end, L, so the checkpoint holds every change logged
//!    before L;
//! 2. has every engine capture what it holds through L
//!    (`StorageEngine::checkpoint`). The row store marks the pages owed
//!    to this checkpoint and copies none (RULES.md D590, D1139). What
//!    plug-ins write to their shadowed directories is held in memory,
//!    then sealed (RULES.md D56). Collection of every table with indexes
//!    or large object columns is held back.
//!
//! It then opens the gate, and writers go on while it
//!
//! 3. logs, after L, the index entries of the versions awaiting
//!    collection (`Change::Stale`) and the large objects they dropped
//!    (`Change::LobStale`, RULES.md D79), which a crash would leave
//!    behind, and gives the holds up;
//! 4. logs and syncs a checkpoint record, so every record before L is
//!    durable before the pages that hold its change. It lets the turn go
//!    for the sync, because on a replicated log the sync may wait for a
//!    backup that holds the turn (RULES.md D57);
//! 5. commits the plug-ins' sealed batch, then has every engine make its
//!    capture durable (`StorageEngine::checkpoint_finish`), so after a
//!    crash the tables are as they were at L;
//! 6. records the image in the catalog file, with each table's and index's
//!    locator, L, and the first record of the oldest transaction open at
//!    L, where recovery starts to read the log;
//! 7. truncates the log before that position, or before the oldest
//!    position an engine still needs, whichever is earlier.
//!
//! A crash between steps 5 and 6 leaves tables ahead of the last image. Recovery
//! redoes and undoes what they hold, which changes nothing, as both are idempotent. A
//! database opened to follow undoes every row change logged past it (RULES.md D4040).
//! Readers never take the gate. Writers wait for steps 1 and 2 only. Checkpoints take
//! turns for their whole lives. A close takes only the turn step 4 lets go, so a
//! checkpoint in its sync then fails, its files closed under it.
//!
//! A checkpoint is taken when asked (`Database::checkpoint`), when the
//! database is closed, and when one comes due. One is due when a
//! transaction ends after CHECKPOINT.AFTER_CHANGES row changes, or after
//! CHECKPOINT.AFTER_BYTES written to the side file or the log (RULES.md
//! D1137), or, under STORAGE.MAX_BYTES, once the log since the last and
//! the side files take their share of the limit (D3420, `files/room.rs`). A failed checkpoint leaves its changes counted. The ending
//! thread asks for the checkpoint job (`db/background.rs`), so no
//! transaction waits for it. Checkpoints overdue are told (`overdue.rs`).
//!
//! A close needs no transaction open. It collects every table's garbage,
//! checkpoints every index method, and logs and syncs its checkpoint
//! record before step 1. It records the image as clean, unless index
//! entries are still owed (`txn/owed.rs`). Those are logged as a
//! checkpoint logs them, and the image is not clean, so the next open
//! recovers. A close that logged nothing since a clean open logs no
//! record, and an image equal to the last is not recorded again (RULES.md
//! D1164). Every call after a close is refused. Before the directory's
//! lock is given up, the spill files are removed and every descriptor is
//! closed (RULES.md D56). A file left open is told as an event.

mod following;
mod given_up;
mod imaged;
mod overdue;
mod record;
mod taking;

pub use overdue::OVERDUE;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::files::DatabaseFiles;
use super::image::Image;
use super::{Database, State, api};
use crate::catalog::{IndexDesc, QualifiedName, TableDesc};
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError};
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn};
use crate::settings::{CHECKPOINT_AFTER_BYTES, CHECKPOINT_AFTER_CHANGES};
use crate::storage::{Kept, Row, RowId, TableStorage};
use crate::sync::{lock, lock_builtin};
use crate::threads::{Turn, Turned};
use crate::txn::{NO_TRANSACTION, Persistence, Sharing, TableLock, Timestamp};
use record::checkpoint_record;

impl Database {
    /// \[DESIGN\] Takes a checkpoint now, as the module's documentation
    /// describes.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database was not opened from files. Otherwise
    /// the errors of logging, of an engine's checkpoint, of writing the
    /// catalog file, or of truncating the log. What the last checkpoint
    /// left then stands.
    pub fn checkpoint(&self) -> Result<()> {
        let taken = self.noted(self.take_checkpoint());
        if let Ok(took) = taken {
            self.emit(&Event::CheckpointTaken { taken: self.checkpoints_taken(), took });
            // A checkpoint taken may still free no log, because an open
            // transaction holds it.
            self.tell_if_overdue();
            self.tell_if_settled();
        }
        taken.map(|_| ())
    }

    /// \[DESIGN\] The checkpoints taken since the database was opened.
    pub fn checkpoints_taken(&self) -> u64 {
        self.files().ok().flatten().map_or(0, |files| files.checkpointer.taken.load(Ordering::Relaxed))
    }

    /// \[DESIGN\] The failure of the log that stopped the database taking
    /// changes, if one did. That is a failed sync, or a failed append of an
    /// abort record (RULES.md D1258). The database then takes no change
    /// until it is opened again and recovered from its log (RULES.md D25).
    pub fn log_failure(&self) -> Option<SqlError> {
        self.snapshot().ok()?.tx.stopped_by()
    }

    /// \[DESIGN\] The error of the last checkpoint the checkpoint thread
    /// took, if it failed; a checkpoint that succeeds clears it.
    pub fn checkpoint_failure(&self) -> Option<SqlError> {
        let files = self.files().ok().flatten()?;
        lock_builtin(&files.checkpointer.failure).clone()
    }

    /// Whether a checkpoint is due. It is when enough row changes were
    /// logged since the last, or enough bytes written to the side file or
    /// the log (RULES.md D1137). The log is counted to `at`, a commit's
    /// record, or else to its end (RULES.md D1231). A log that holds its
    /// records in memory has it due too once they take their share of the
    /// budget (RULES.md D3306), and under STORAGE.MAX_BYTES once what it
    /// gives back takes its share of the limit (RULES.md D3420).
    fn checkpoint_due(&self, at: Option<Lsn>) -> bool {
        let (Ok(Some(files)), Ok(current)) = (self.files(), self.snapshot()) else { return false };
        let (changes, bytes) = (current.settings.integer(CHECKPOINT_AFTER_CHANGES), current.settings.integer(CHECKPOINT_AFTER_BYTES));
        let logged = current.log.as_deref().map_or(0, |log| current.tx.bytes_since_checkpoint(log, at.unwrap_or_else(|| log.end())));
        let written = files.shadows.pending_bytes().max(logged);
        let held = current.log.as_deref().is_some_and(|log| log.holds_records() && logged >= held_share(&current).max(1));
        let owed = current.files.checkpoint_owed(logged);
        i128::from(current.tx.since_checkpoint()) >= changes || i128::from(written) >= bytes || held || owed
    }

    /// Asks for the checkpoint job if a checkpoint is due, the log counted
    /// to `at` (`checkpoint_due`). It then tells if checkpoints are overdue
    /// (`overdue.rs`), as each checkpoint taken does.
    pub(super) fn checkpoint_if_due(&self, at: Option<Lsn>) {
        if self.checkpoint_due(at) {
            self.request_checkpoint();
            self.tell_if_overdue();
        }
    }

    /// \[DESIGN\] Closes the database cleanly, as the module's
    /// documentation describes. Opening its directory again reopens it in
    /// place. A database not closed is recovered from its last checkpoint
    /// when opened.
    ///
    /// A replica's database that follows takes a following checkpoint
    /// instead, which logs nothing. A deposed one takes none (RULES.md D57,
    /// `close_held`).
    ///
    /// \[DESIGN\] One whose log failed is closed with no checkpoint, as a
    /// crash leaves it, and recovers as it opens (RULES.md D25, D3823).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from files, or a transaction is
    /// open. The errors of a checkpoint or of an index method's checkpoint.
    /// The database is then left open.
    pub fn close(&self) -> Result<()> {
        let clean = self.log_failure().is_none();
        let closed = self.noted(self.close_files());
        if closed.is_ok() && clean {
            self.emit(&Event::Closed);
        }
        closed
    }

    /// `close`'s work. The background threads are stopped first, and let
    /// start again if the close fails (RULES.md D55).
    fn close_files(&self) -> Result<()> {
        self.background_closing();
        let closed = self.close_closing();
        if closed.is_err() {
            self.background_reopened();
        }
        closed
    }

    /// `close_files`' work, no background work's thread running.
    fn close_closing(&self) -> Result<()> {
        let Some(files) = self.files()? else { return self.close_given_up() };
        let _turn = files.checkpointer.taking.take("a checkpoint")?;
        let current = self.snapshot()?;
        if matches!(current.tx.held(), Some(crate::txn::Held::Following | crate::txn::Held::Deposed)) {
            return self.close_held(&files, &current);
        }
        if current.tx.stopped_by().is_some() {
            self.close_as_left(&files, &current);
            return Ok(());
        }
        self.checkpoint_closing(&files, &current).and_then(|()| super::backup::end_journal(&files))?;
        self.mark_closed();
        self.close_every_file(&current);
        // Another may open it now.
        lock(&files.held)?.take();
        Ok(())
    }

    /// \[EXTENSION\] Closes its files as `close` does, but leaves the
    /// handle open, so its service is begun again in place over its
    /// directory changed (`standby/grouped.rs`, RULES.md D2931). Returns
    /// the position before which its files hold every record of its log,
    /// if the checkpoint it took was clean.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from its files, or a transaction
    /// is open; as `close`'s checkpoint.
    pub(in crate::db) fn close_in_place(&self) -> Result<Option<Lsn>> {
        let files = self.files()?.ok_or_else(|| api("[DESIGN] only a database opened from its files is closed in place"))?;
        let current = self.snapshot()?;
        {
            let _turn = files.checkpointer.taking.take("a checkpoint")?;
            self.checkpoint_closing(&files, &current)?;
        }
        let through = files.catalog.last().and_then(|last| Image::clean_through(&last));
        self.close_every_file(&current);
        // The handle is opened again, and its files with it.
        current.files.open_again();
        lock(&files.held)?.take();
        Ok(through)
    }

    /// The checkpoint a clean close takes, of `current`, its image durable
    /// and its run ended (RULES.md D1164). A close with index entries
    /// still owed is not clean, and logs them.
    fn checkpoint_closing(&self, files: &DatabaseFiles, current: &State) -> Result<()> {
        // The gate is shut after the turn is taken, because a definition
        // holds the gate while it waits for the turn.
        let _shut = current.tx.gate.shut();
        self.change(|st| {
            // After a failed sync of the log, a close is never clean, so
            // the next open recovers (RULES.md D25).
            st.tx.taking_changes()?;
            if st.tx.active() > 0 {
                return Err(api("[DESIGN] a database is closed with no transaction open"));
            }
            let tables = st.catalog.tables();
            st.gc_waiting(tables.iter().map(|t| &t.name));
            for method in st.methods.values() {
                method.checkpoint()?;
            }
            // With index entries still owed, the close is not clean. They
            // are logged, and the next open recovers and takes them back.
            let clean = st.owing().is_none();
            // [DESIGN] RULES.md D1164. With nothing logged since a clean
            // close, no checkpoint record is logged and the image's
            // position stands.
            let ended = files.catalog.last().and_then(|last| Image::clean_through(&last));
            let as_left = st.log.as_ref().is_some_and(|log| ended == Some(log.end()));
            let ending = match (clean, as_left) {
                (false, _) => Ending::NotClean,
                (true, false) => Ending::Clean,
                (true, true) => Ending::CleanAsLeft,
            };
            let (image, counted) = st.capture_checkpoint(ending)?;
            if !clean {
                st.log_stale(&st.hold_stale(), image.through)?;
            }
            st.counted_if(st.complete_checkpoint(files, image), counted)
        })?;
        // [DESIGN] RULES.md D1164. The image is durable, so the run ends.
        files.ended()
    }

    /// \[DESIGN\] Closes a replica's database (RULES.md D57). Its changes
    /// are held, so it logs no checkpoint record of a clean close. If it
    /// follows, every record it holds is committed, and it takes a
    /// following checkpoint, which logs nothing, unless it replayed nothing
    /// since it was opened. If it was deposed, it may hold records it wrote
    /// as primary that the group did not commit, so it takes no checkpoint
    /// and its last stands. Its files are then closed. Opened again, it
    /// recovers from its last checkpoint alone, and follows.
    fn close_held(&self, files: &DatabaseFiles, current: &State) -> Result<()> {
        let _shut = current.tx.gate.shut();
        if current.tx.active() > 0 {
            return Err(api("[DESIGN] a database is closed with no transaction open"));
        }
        let following = lock_builtin(&current.tx.following).clone();
        let replayed_since = Lsn(following.replayed.0.saturating_add(1)) >= following.image;
        if current.tx.held() == Some(crate::txn::Held::Following) && replayed_since {
            self.take_following_checkpoint(files)?;
        }
        self.mark_closed();
        self.close_every_file(current);
        lock(&files.held)?.take();
        Ok(())
    }

    /// Removes the spill files of `st` and closes every file's descriptor,
    /// so none is opened after (RULES.md D56). A spill file not removed, or
    /// a file still being read or written, is told as an event.
    fn close_every_file(&self, st: &State) {
        if let Err(e) = st.work.clear_temp() {
            self.emit(&Event::Failed(e));
        }
        let open = st.files.close_all();
        if !open.is_empty() {
            let paths: Vec<String> = open.iter().map(|p| p.display().to_string()).collect();
            let why = format!("[DESIGN] files left open as the database closed: {}", paths.join(", "));
            self.emit(&Event::Failed(SqlError::new(Code::Io, why)));
        }
    }
}

/// \[DESIGN\] What a database's checkpoints share.
#[derive(Default)]
pub(super) struct Checkpointer {
    /// Taken while a checkpoint runs, so checkpoints take turns. It refuses
    /// a checkpoint asked for from within one (RULES.md R-ERR-4). An export
    /// takes it too, so no checkpoint changes the files it lists
    /// (`db/export.rs`).
    pub(super) taking: Turn,
    /// Taken for a checkpoint's whole life, so checkpoints take turns
    /// while `taking` is let go for the sync.
    whole: Turn,
    taken: AtomicU64,
    failure: Mutex<Option<SqlError>>,
    /// When checkpoints overdue were last told (`overdue.rs`).
    overdue_told: Mutex<Option<Instant>>,
}

/// \[DESIGN\] The bytes of a log held in memory past which a checkpoint
/// is due, a share of the budget (`HELD_LOG_SHARE`, RULES.md D3306).
fn held_share(st: &State) -> u64 {
    u64::try_from(st.memory.limit().checked_div(crate::log::HELD_LOG_SHARE).unwrap_or(0)).unwrap_or(u64::MAX)
}

/// The checkpoint job's work. It takes the checkpoint if one is still due,
/// since one taken meanwhile may have made it due no more, and keeps the
/// outcome.
///
/// # Errors
///
/// The checkpoint's.
pub(super) fn checkpointed(db: &Database) -> Result<Option<Duration>> {
    if db.checkpoint_due(None) {
        let outcome = db.checkpoint();
        if let Ok(Some(files)) = db.files() {
            *lock_builtin(&files.checkpointer.failure) = outcome.as_ref().err().cloned();
        }
        outcome?;
    }
    Ok(None)
}

/// How a checkpoint's image ends the database's run (`capture_checkpoint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    /// Not clean. A checkpoint taken, or a close owing index entries.
    NotClean,
    /// A clean close, after its checkpoint record.
    Clean,
    /// A clean close of a log as the last clean close left it, which logs
    /// no checkpoint record (RULES.md D1164).
    CleanAsLeft,
}

impl State {
    /// The first table that owes index entries collection could not take
    /// back, if one does (`txn/owed.rs`).
    pub(super) fn owing(&self) -> Option<QualifiedName> {
        let owes = |t: &&TableDesc| self.lock_of(&t.name).is_ok_and(|lock| !lock.owed.is_empty());
        self.catalog.tables().into_iter().find(owes).map(|t| t.name.clone())
    }

    /// Steps 1 and 2 of the module's documentation, with writers held. It
    /// returns the image without the tables' locators, and the row changes
    /// logged through L. Once the checkpoint is taken, those no longer
    /// count toward the next (CHECKPOINT.AFTER_CHANGES, `counted_if`). A
    /// clean close logs and syncs its checkpoint record first, so L is the
    /// log's end after it. A close of a log as the last clean close left it
    /// logs none, so L is where that close's image names (RULES.md D1164).
    fn capture_checkpoint(&self, ending: Ending) -> Result<(Image, u64)> {
        let clean = ending != Ending::NotClean;
        let log = self.file_log()?;
        self.checkpoint_refused()?;
        // [DESIGN] RULES.md D470. The records open transactions hold are
        // written before L, as the changes the image holds were made
        // before it.
        self.tx.write_held()?;
        if ending == Ending::Clean {
            let at = checkpoint_record(&*log)?;
            self.tx.sync(&*log, at)?;
        }
        // [DESIGN] RULES.md D57. A follower's records after those replayed
        // may not be committed, and a view change may replace them. So the
        // checkpoint holds the records through the last replayed, and no
        // more.
        let through = match self.tx.held() {
            Some(crate::txn::Held::Following) => Lsn(lock_builtin(&self.tx.following).replayed.0.saturating_add(1)),
            Some(crate::txn::Held::Deposed | crate::txn::Held::Retired | crate::txn::Held::Awaiting) | None => log.end(),
        };
        self.capture_engines(through)?;
        let counted = self.tx.captured(through);
        let image = self.image_of(clean, (through, self.tx.oldest_logged().map_or(through, |first| first.min(through))))?;
        Ok((image, counted))
    }

    /// Every engine's capture through `through`. What the plug-ins'
    /// shadowed directories write meanwhile is held in memory, then sealed
    /// (RULES.md D56). The hold is given up if a capture fails.
    fn capture_engines(&self, through: Lsn) -> Result<()> {
        self.plugins.hold()?;
        let captured = self.engines.values().try_for_each(|engine| engine.checkpoint(through)).and_then(|()| self.plugins.seal());
        if captured.is_err() {
            // The capture's error is the one reported, as it is the cause.
            // A release that fails leaves what was held in memory.
            let _ = self.plugins.release();
        }
        captured
    }

    /// Whether a checkpoint may be taken. It may not once a sync of the log
    /// failed, because its image would claim what the log may not hold
    /// (`txn/logging.rs`). Nor may it while a table is damaged, whose state
    /// no transaction made, so recovery from the last checkpoint and the
    /// log can repair it (RULES.md D19).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 after a failed sync of the log. SQLCODE -914 naming the
    /// first table damaged.
    pub(super) fn checkpoint_refused(&self) -> Result<()> {
        self.tx.taking_changes()?;
        match self.damaged_tables().first() {
            Some(table) => Err(SqlError::new(
                Code::Damaged,
                format!("[DESIGN] {table} is damaged: no checkpoint is taken until it is repaired (`Database::repair_table`)"),
            )),
            None => Ok(()),
        }
    }

    /// Returns `finished`, the outcome of a checkpoint that holds the first
    /// `counted` row changes logged. If it was taken, they no longer count
    /// toward the next. If it failed, they still do, so the next is due as
    /// soon as it would have been.
    fn counted_if(&self, finished: Result<()>, counted: u64) -> Result<()> {
        if finished.is_ok() {
            self.tx.checkpointed(counted);
        }
        finished
    }

    /// What awaits collection as the pages are captured, under the gate.
    /// That is each table with indexes or large object columns, its
    /// collection held back until the entries are logged, and the timestamp
    /// of the last commit captured. A close collects every version first,
    /// and needs it only for the index entries owed (`txn/owed.rs`).
    fn hold_stale(&self) -> Stale {
        let mut tables = Vec::new();
        for table in self.catalog.tables() {
            let indexes: Vec<IndexDesc> = self.catalog.indexes(&table.name).into_iter().cloned().collect();
            let (Ok(storage), Ok(lock)) = (self.storage_of(&table.name), self.lock_of(&table.name)) else { continue };
            // A table of large objects logs those awaiting collection.
            let lobs = table.columns.iter().any(|c| matches!(c.data_type, crate::value::DataType::Lob { .. }));
            if !indexes.is_empty() || lobs {
                lock.hold_collection();
                tables.push((Arc::clone(storage), indexes, Arc::clone(lock), table.name.clone()));
            }
        }
        Stale { as_of: self.tx.stable(), tables }
    }

    /// Logs the index entries of the versions `stale` holds (its tables'
    /// `TableStorage::garbage`), each as it is read, and those its tables
    /// owe (`txn/owed.rs`). Each record names the checkpoint holding every
    /// change before `through`, for recovery from it to take back
    /// (`db/recovery.rs`). The large objects those versions dropped are
    /// logged too. The records are written after `through`, so recovery
    /// reads them, and before the checkpoint record whose sync makes them
    /// durable before the image is recorded.
    fn log_stale(&self, stale: &Stale, through: Lsn) -> Result<()> {
        let log = self.file_log()?;
        for (storage, indexes, lock, name) in &stale.tables {
            if !indexes.is_empty() {
                let sharing: Vec<Sharing> = indexes.iter().map(|ix| Sharing::of(ix, lock)).collect();
                for read in Arc::clone(storage).garbage(stale.as_of) {
                    let (row, values, kept) = read?;
                    log_entries(&*log, (through, indexes, &sharing), row, (&values, kept))?;
                }
            }
            // [DESIGN] RULES.md D79. The large objects a crash would leave kept.
            for ids in storage.stale_lobs()?.chunks(STALE_OBJECTS) {
                let change = Change::LobStale { through, table: name.clone(), ids: ids.to_vec() };
                log.append(&Record { tx: NO_TRANSACTION, change }.encode())?;
            }
            lock.owed.each(&mut |index, key, row| {
                let change = Change::Stale { through, index: index.to_owned(), row, key: key.0.clone() };
                let record = Record { tx: NO_TRANSACTION, change };
                record.sized()?;
                log.append(&record.encode()).map(|_| ())
            })?;
        }
        Ok(())
    }

    /// The rest of a close's checkpoint. Unless the close logged its record
    /// already, a checkpoint record is logged and synced, so the log is
    /// durable past L before the pages that hold what it records. Then
    /// `record_and_truncate` does steps 5 to 7.
    fn complete_checkpoint(&self, files: &DatabaseFiles, image: Image) -> Result<()> {
        if !image.clean {
            let log = self.file_log()?;
            let at = checkpoint_record(&*log)?;
            self.tx.sync(&*log, at)?;
        }
        self.record_and_truncate(files, image)
    }

    /// Step 4. The checkpoint record is logged, the checkpoints' `turn` is
    /// let go, and the log is synced through the record. So every record
    /// before L, and the stale entries, are durable before the image is
    /// recorded.
    fn sync_checkpoint_record(&self, turn: Turned<'_>, image: &Image) -> Result<()> {
        let log = self.file_log()?;
        let at = if image.clean { None } else { Some(checkpoint_record(&*log)?) };
        drop(turn);
        at.map_or(Ok(()), |at| self.tx.sync(&*log, at))
    }

    /// Steps 5 to 7, with the turn held. Every engine's capture is made
    /// durable, the image is recorded with the tables' locators and kept by
    /// a store, and the log is truncated.
    fn record_and_truncate(&self, files: &DatabaseFiles, image: Image) -> Result<()> {
        let log = self.file_log()?;
        let kept = self.record_kept(files, image)?;
        let logged = self.storage.values().filter(|s| s.capabilities().persistence == Persistence::Logged);
        let needed = logged.map(|s| s.durable_through()).fold(kept, Ord::min);
        // Nor past what the archive still lacks (RULES.md D163).
        log.truncate_before(files.archived.clamp(needed))
    }
}

/// Logs the entry of row `row`, of `values`, as stale as of the checkpoint
/// through `through`. It is logged for each of `indexes` that holds its key
/// (`IndexDesc::entry_of`) and does not share the entry with the version
/// after it, as `kept` tells.
fn log_entries(
    log: &dyn Log,
    (through, indexes, shared): (Lsn, &[IndexDesc], &[Sharing]),
    row: RowId,
    (values, kept): (&Row, Kept),
) -> Result<()> {
    for (ix, sharing) in indexes.iter().zip(shared) {
        // One its successor shares stays (RULES.md D443).
        if sharing.shares(kept) {
            continue;
        }
        let Some(key) = ix.entry_of(values) else { continue };
        let change = Change::Stale { through, index: ix.name.clone(), row, key: key.0 };
        let record = Record { tx: NO_TRANSACTION, change };
        record.sized()?;
        log.append(&record.encode())?;
    }
    Ok(())
}

/// The tables whose entries awaiting collection a checkpoint logs, each
/// with its indexes and its lock, and the timestamp of the last commit it
/// captured. Dropped, it gives up its hold on their collection.
struct Stale {
    as_of: Timestamp,
    tables: Vec<Held>,
}

/// A table whose collection a checkpoint holds back. It holds the table's storage, indexes, lock and name.
type Held = (Arc<dyn TableStorage>, Vec<IndexDesc>, Arc<TableLock>, QualifiedName);

/// \[DESIGN\] The most large objects one record of those awaiting
/// collection names, 64 KiB of eight-octet ids.
const STALE_OBJECTS: usize = 8192;

impl Drop for Stale {
    fn drop(&mut self) {
        for (_, _, lock, _) in &self.tables {
            lock.release_collection();
        }
    }
}
