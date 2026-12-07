//! \[DESIGN\] A replica's database opened from its files to follow, and
//! opened again in place once deposed (RULES.md D57). Its files' log is
//! the replica's, whose records after the last checkpoint may not be
//! committed, as a view change may yet replace them. So it recovers from
//! its last checkpoint alone [VRR §5.1]. It reads the records before the
//! checkpoint's position, and the entries of versions awaiting collection
//! the checkpoint logged after it (`Change::Stale`). A transaction open
//! there is undone, as recovery undoes one. It then follows from the first
//! record of the oldest transaction open at the checkpoint. Given again,
//! the records before the checkpoint's position are applied already, but
//! for those of the transactions it holds again (`db/standby.rs`).
//!
//! \[DESIGN\] The records its group knows committed past the checkpoint,
//! which its replica's log holds and tells (`Log::committed`), are then
//! followed at once, as `Standby::replay` follows them (RULES.md D1413). No
//! view change replaces a record committed. So it opens holding what it
//! held before, not the state of its last checkpoint, whose users and rows
//! a client would see go and come back.
//!
//! Opened again in place, it is the same handle, and keeps its jobs,
//! settings, sinks and the system tables registered since. Its state is
//! made again as it was before it was first opened from its files, and its
//! files are opened again into it. Its database's values come back from
//! them, and its node's values, in none of them, are kept as they were
//! before it was opened again (RULES.md D3321). A session begun before is refused from
//! then on (`database/service.rs`), and so is a change of the definitions
//! a call of it makes outside a transaction, though the call began before
//! (`database/admitted.rs`). Its first opening is kept, created in
//! its directory or found there. So a try that failed part way, as a full
//! disk fails one, giving its files up, is followed by one that begins
//! from that same opening (RULES.md D57, D1429).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::files::{LOCK, Mode, OpenOptions};
use super::super::formats::FileFormats;
use super::super::image::Image;
use super::super::recovery::{Definitions, Touched};
use super::super::stores::StorePlace;
use super::super::{Database, RecoveryReport, State, api};
use crate::diagnostics::{Event, ReplicaChange};
use crate::disk::block::DATABASE_ID_BYTES;
use crate::disk::encoding::Pipeline;
use crate::disk::io::{FileLock, FileSystem};
use crate::error::Result;
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn, sealed};
use crate::sync::{lock, lock_builtin};
use crate::txn::{Covered, Following, Held, Transactions};

/// \[DESIGN\] How a database was first opened from its files. It holds its
/// file manager, its directory, its options, and its state before, from
/// which it is opened again in place.
pub(in crate::db) struct Opening {
    pub(in crate::db) fs: Arc<dyn FileSystem>,
    pub(in crate::db) dir: PathBuf,
    pub(in crate::db) options: OpenOptions,
    pub(in crate::db) state: Arc<State>,
    /// \[EXTENSION\] Whether that first opening ended opened, so every
    /// opening of `dir` after it is one in place, which never makes the
    /// database anew unless the directory is marked so (RULES.md D3620).
    pub(in crate::db) opened: AtomicBool,
    /// \[DESIGN\] Whether its files were last made anew to follow, in a
    /// directory marked made again, so it holds none of its group's state
    /// until it holds a record of its group's log (RULES.md D4200). Opened
    /// again in place before that, over the catalog made so, it holds none
    /// still.
    made_anew: AtomicBool,
    /// \[DESIGN\] What it awaits, its replica's log found lost, until it
    /// takes its group's state or whole log (RULES.md D3806).
    awaited: Mutex<Option<Awaited>>,
}

/// \[DESIGN\] A first opening that found its replica's log lost (RULES.md
/// D3806). Its files are kept as found, none of them opened, and its
/// directory is locked meanwhile, as an opened database's is.
struct Awaited {
    /// The id of the database its files hold, which the database made
    /// there again takes, so the segments of its log still name it.
    database: [u8; DATABASE_ID_BYTES],
    /// The lock on its directory, given up as it is opened there.
    _held: FileLock,
}

/// \[DESIGN\] What a first opening to follow found of a log lost
/// (RULES.md D3806).
struct LostLog {
    /// The id of the database its files hold.
    database: [u8; DATABASE_ID_BYTES],
    /// Where the log its replica keeps ends.
    ends: Lsn,
    /// The position before which its last checkpoint needs every record.
    needs: Lsn,
}

impl Opening {
    /// How a database is first opened from `dir` of `fs` with `options`,
    /// from `state`, not yet ended opened.
    pub(in crate::db) fn first(fs: Arc<dyn FileSystem>, dir: PathBuf, options: OpenOptions, state: Arc<State>) -> Opening {
        Opening { fs, dir, options, state, opened: AtomicBool::new(false), made_anew: AtomicBool::new(false), awaited: Mutex::new(None) }
    }

    /// \[DESIGN\] Whether it awaits its group's state, its log lost
    /// (RULES.md D3806).
    pub(in crate::db) fn awaits(&self) -> Result<bool> {
        Ok(lock(&self.awaited)?.is_some())
    }

    /// \[DESIGN\] The id of the database its files hold, if it awaits its
    /// group's state (RULES.md D3806).
    pub(in crate::db) fn awaited_database(&self) -> Result<Option<[u8; DATABASE_ID_BYTES]>> {
        Ok(lock(&self.awaited)?.as_ref().map(|awaited| awaited.database))
    }

    /// \[DESIGN\] Awaits its group's state no more, as it is opened in its
    /// directory now, the lock on it given up. Gives the id of the
    /// database its files held, if it awaited the state (RULES.md D3806).
    pub(in crate::db) fn end_awaiting(&self) -> Result<Option<[u8; DATABASE_ID_BYTES]>> {
        Ok(lock(&self.awaited)?.take().map(|awaited| awaited.database))
    }

    /// Whether an opening of `dir` is one in place, after the first ended
    /// opened.
    pub(in crate::db) fn in_place(&self, dir: &Path) -> bool {
        self.opened.load(Ordering::Acquire) && self.dir == dir
    }
}

impl Database {
    /// \[DESIGN\] Opens the database kept in `dir` of `fs` into this one, as
    /// `open_files` does, to follow the log a group of replicas keeps, its
    /// files' log being its replica's (RULES.md D57). It is recovered from
    /// its last checkpoint alone, as the module's documentation tells.
    /// Returns through where it holds the log. The records after, once
    /// committed, are given it (`Standby::replay`).
    ///
    /// # Errors
    ///
    /// As `open_files`; SQLCODE -900, SQLSTATE TBR02, if it holds a table
    /// keeping state outside its directory and log, which no state transfer
    /// carries (RULES.md D57): it is then deposed. SQLCODE -910 if its
    /// member file records a database kept by no group (RULES.md D3670).
    ///
    /// \[DESIGN\] Where its replica's log was lost (`log_lost`), none of
    /// its files is opened, nor any removed. It holds the log through 0
    /// and serves nothing, not even reads, so its replica fetches the
    /// group's state, which it installs whole, as a new member does. Given
    /// the group's whole log instead, from its first record, it is made
    /// anew in its directory then and takes it. Its files stay as they
    /// were until then, and it is told as the replica event `log_lost`, with where
    /// the log ends and what its last checkpoint needs. A group none of
    /// whose members holds the state leaves it so, serving nothing, its
    /// files kept for the operator (RULES.md D3806).
    pub fn open_following(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions) -> Result<Lsn> {
        // [EXTENSION] RULES.md D3670. Before its files are looked at, a
        // directory holding a database kept alone is refused.
        self.directory_awaited(&**fs, dir, Mode::Follow)?;
        if let Some(lost) = self.log_lost(fs, dir)? {
            return self.await_state(fs, dir, options, &lost);
        }
        self.open_files_to(fs, dir, options, Mode::Follow)?;
        self.follow_committed()
    }

    /// \[DESIGN\] Its first opening of `dir` of `fs`, whose replica's log
    /// was lost as `lost` tells, kept with none of its files opened. It
    /// awaits its group's state, as `open_following` tells (RULES.md D3806).
    /// Returns the position it holds the log through, 0.
    fn await_state(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions, lost: &LostLog) -> Result<Lsn> {
        let managed = self.first_opened(fs, dir, options)?;
        let held = managed.lock(&dir.join(LOCK))?;
        let opening = self.first_opening("awaits its group's state")?;
        *lock(&opening.awaited)? = Some(Awaited { database: lost.database, _held: held });
        self.snapshot()?.tx.hold(Some(Held::Awaiting));
        self.emit(&Event::Replica { change: ReplicaChange::LogLost { ends: lost.ends.0, needs: lost.needs.0 } });
        Ok(Lsn(0))
    }

    /// \[DESIGN\] Whether it awaits its group's state, its replica's log
    /// lost (RULES.md D3806).
    pub(in crate::db) fn state_awaited(&self) -> Result<bool> {
        match self.opening()? {
            Some(opening) => opening.awaits(),
            None => Ok(false),
        }
    }

    /// \[DESIGN\] Notes whether the files its opening made were
    /// `made_anew`, to follow, in a directory marked made again (RULES.md
    /// D4200).
    pub(in crate::db) fn note_made_anew(&self, made_anew: bool) -> Result<()> {
        if let Some(opening) = self.opening()? {
            opening.made_anew.store(made_anew, Ordering::Release);
        }
        Ok(())
    }

    /// \[DESIGN\] Takes out the mark of its directory, made again, and its
    /// note, once a database made anew holds a record of its group's log,
    /// as a replay gives it, so it serves as any member (RULES.md D4201). An
    /// install opens it again, which settles the mark itself.
    ///
    /// # Errors
    ///
    /// The file system's; SQLCODE -910 if the database is closed.
    pub(in crate::db) fn made_anew_held(&self) -> Result<()> {
        let Some(opening) = self.opening()? else { return Ok(()) };
        if !opening.made_anew.load(Ordering::Acquire) {
            return Ok(());
        }
        if self.holds_through()? == Lsn(0) {
            return Ok(());
        }
        super::super::files::unmark_remade(&*opening.fs, &opening.dir)?;
        opening.made_anew.store(false, Ordering::Release);
        Ok(())
    }

    /// \[DESIGN\] Whether it holds none of its group's state and awaits it
    /// (RULES.md D4200). It does while its log is lost (RULES.md D3806),
    /// and while, made anew to follow in a directory marked made again, it
    /// holds no record of its group's log. A database promoted, retired or
    /// never opened from its files does not.
    pub(in crate::db) fn holds_no_group_state(&self) -> Result<bool> {
        let Some(opening) = self.opening()? else { return Ok(false) };
        let st = self.snapshot()?;
        Ok(match st.tx.held() {
            Some(Held::Awaiting) => true,
            Some(Held::Following | Held::Deposed) => {
                opening.made_anew.load(Ordering::Acquire) && lock_builtin(&st.tx.following).replayed == Lsn(0)
            }
            Some(Held::Retired) | None => false,
        })
    }

    /// \[DESIGN\] Made anew in its directory, if it awaits its group's
    /// state, as it is given the group's whole log from its first record
    /// (RULES.md D3806). Its files are given up then, the directory marked
    /// made again first with the id of the database they held (RULES.md
    /// D3620), and it is opened there to follow, holding no record.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a file cannot be removed or written; as
    /// `open_following`.
    pub(in crate::db) fn take_whole_log(&self) -> Result<()> {
        let Some(opening) = self.opening()? else { return Ok(()) };
        if !opening.awaits()? {
            return Ok(());
        }
        self.end_service(&opening, "it takes its group's whole log")?;
        let database = opening.awaited_database()?;
        super::import::clear_state_files(&*opening.fs, &opening.dir, database.as_ref())?;
        opening.end_awaiting()?;
        self.open_managed(&opening.fs, &opening.dir, &opening.options, Mode::Follow)?;
        opening.opened.store(true, Ordering::Release);
        self.stay_retired()?;
        self.service_opened();
        Ok(())
    }

    /// \[DESIGN\] The records of its log past where it holds the log,
    /// through where its group knows them committed (`Log::committed`),
    /// followed as `Standby::replay` follows them (RULES.md D1413). Returns
    /// through where it then holds the log.
    pub(super) fn follow_committed(&self) -> Result<Lsn> {
        let holds = self.holds_through()?;
        let Some(log) = self.snapshot()?.log.clone() else { return Ok(holds) };
        let through = log.committed();
        if through <= holds {
            return Ok(holds);
        }
        let from = Lsn(holds.0.saturating_add(1));
        let mut committed = log.read_from(from).take_while(|read| within(read, through)).peekable();
        // A log let go past where it holds it gives it none, and its group
        // gives it the state (RULES.md D57).
        if committed.peek().is_some_and(|read| read.as_ref().is_ok_and(|(at, _)| *at != from)) {
            return Ok(holds);
        }
        super::Standby::replay(self, &mut committed)?;
        self.holds_through()
    }

    /// \[DESIGN\] Whether the files in `dir` hold a checkpoint while the
    /// log its replica keeps does not hold every record before the
    /// checkpoint's position, as when `log/` was removed. With them went the
    /// records that undo the transactions open at the checkpoint, whose
    /// versions the checkpoint's pages hold. So the files cannot be opened,
    /// and the database awaits the group's state, its files kept (RULES.md
    /// D57, D3806). Only a database kept by a group, whose log storage is
    /// set, is so. Returns what was found, if they are so.
    fn log_lost(&self, fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<Option<LostLog>> {
        let Some(logs) = self.log_storage_set()? else { return Ok(None) };
        let snapshot = self.snapshot()?;
        let reading = FileFormats {
            hash: snapshot.checksum_function(&snapshot.settings)?,
            pipeline: Pipeline::none(),
            hashes: snapshot.hashes.clone(),
            encodings: snapshot.encodings.all()?,
        };
        let place = StorePlace::new(fs, dir, &reading);
        let Some(catalog) = self.catalog_storage()?.open(&place)? else { return Ok(None) };
        let Some(last) = catalog.last() else { return Ok(None) };
        let image = Image::decode(&last, &snapshot.types)?;
        if image.through == Lsn(0) {
            return Ok(None);
        }
        let Some(log) = logs.open(&place)? else { return Ok(None) };
        // The checkpoint holds every record before its position.
        let ends = log.log.end();
        Ok((ends < image.through).then_some(LostLog { database: image.database, ends, needs: image.through }))
    }

    /// Once opened as `mode` says, from a checkpoint holding every record
    /// before `through`, the oldest transaction open there beginning at
    /// `start`. If it is to follow, it follows from `start`, unless it holds
    /// a table keeping state outside its directory and log. Then it is
    /// deposed and refused (SQLCODE -900, SQLSTATE TBR02, RULES.md D57).
    /// Its clock reads at `covered`, the checkpoint's covered timestamp
    /// (RULES.md D1503).
    pub(in crate::db) fn follow_if(&self, mode: Mode, (through, start): (Lsn, Lsn), covered: &Covered) -> Result<()> {
        if mode == Mode::Follow {
            let tx = Arc::clone(&self.snapshot()?.tx);
            let replayed = Lsn(start.0.saturating_sub(1));
            tx.follow_from(Following { image: through, replayed, replicated: true, covered: covered.clone(), marked: None });
            tx.hold(Some(Held::Following));
            // [DESIGN] RULES.md D1580. Its indexes train nothing of their own.
            self.follow_indexes(true)?;
            // A table no state transfer carries: it serves no change, and
            // follows nothing, until it is opened again.
            if let Err(refused) = self.snapshot()?.refuse_kept_elsewhere("opened to follow a group's log") {
                tx.hold(Some(Held::Deposed));
                return Err(refused);
            }
        }
        Ok(())
    }

    /// Through where it holds the log it follows.
    pub(in crate::db) fn holds_through(&self) -> Result<Lsn> {
        Ok(lock_builtin(&self.snapshot()?.tx.following).replayed)
    }

    /// Recovery from the checkpoint holding every record before `through`
    /// alone. It reads `log` from `from`, its records before `through`, and
    /// the entries the checkpoint logged after it, up to the checkpoint
    /// record that ends it.
    pub(in crate::db) fn replay_to_image(&self, log: &dyn Log, from: Lsn, through: Lsn) -> Result<(RecoveryReport, Touched)> {
        let (encodings, types) = self.openers()?;
        let opened = log.read_from(from).map(|read| read.and_then(|(at, bytes)| Ok((at, sealed::open(&bytes, &encodings, &types)?))));
        let mut kept = opened.take_while(|read| !ends_image(read, through)).filter(|read| of_image(read, through));
        self.replay_records(&mut kept, Definitions::From(through))
    }

    /// Opens the database, deposed or following, again in place, as the
    /// module's documentation tells. Returns through where it then holds
    /// the log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was never opened from its files, or serves; as
    /// `open_following`, but SQLCODE -918 (SQLSTATE 53100) as RULES.md
    /// D3641 words it, naming the limit and what an operator does, if
    /// STORAGE.MAX_BYTES refused what it wrote.
    pub(in crate::db) fn reopen_in_place(&self) -> Result<Lsn> {
        // [DESIGN] RULES.md D3641. A try STORAGE.MAX_BYTES refused is told
        // to logins until a try opens it.
        self.reopened_in_place().map_err(|refused| self.note_reopen_refused(refused))
    }

    /// `reopen_in_place`'s work.
    fn reopened_in_place(&self) -> Result<Lsn> {
        let opening = self.first_opening("is opened again")?;
        self.end_service(&opening, "it is opened again")?;
        // [DESIGN] RULES.md D3806. Its log lost, it awaits its group's
        // state still, none of its files opened.
        if opening.awaits()? {
            self.snapshot()?.tx.hold(Some(Held::Awaiting));
            self.stay_retired()?;
            self.service_opened();
            return Ok(Lsn(0));
        }
        self.open_managed(&opening.fs, &opening.dir, &opening.options, Mode::Follow)?;
        let holds = self.follow_committed()?;
        self.stay_retired()?;
        self.service_opened();
        Ok(holds)
    }

    /// \[DESIGN\] How it was first opened from its files, whether it was
    /// created there or opened (RULES.md D57). It is kept from then on, and
    /// the database is opened again from it in place, though a try that
    /// failed part way, as a full disk fails one, gave its files up.
    /// `deed` says what needs it, for the refusal.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was never opened from its files.
    pub(in crate::db) fn first_opening(&self, deed: &str) -> Result<Arc<Opening>> {
        self.opening()?.ok_or_else(|| api(format!("[DESIGN] RULES.md D57: only a database opened from its files {deed}")))
    }

    /// Refuses a database serving, which is deposed before `deed`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it serves.
    pub(in crate::db) fn deposed_before(&self, deed: &str) -> Result<()> {
        if self.snapshot()?.tx.held().is_none() {
            return Err(api(format!("[DESIGN] RULES.md D57: a database serving is deposed before {deed}")));
        }
        Ok(())
    }

    /// Ends its service in place and begins another over `opening`'s state,
    /// the one it was first opened with, its node's settings as they are
    /// now (`Settings::take_node_values`) and the defaults the memory limit
    /// followed sets (`State::follow_defaults`). The new service starts with no
    /// transactions, and its sequences' counters are those the log replayed
    /// anew sets. The system tables registered since it was first opened (a
    /// replica's REPLICAS) are the handle's, and are kept. Its files are
    /// given up, unless a try to open it again that failed part way gave
    /// them up already (RULES.md D57). `deed` says what ends the service,
    /// for the refusal.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it serves, deposed by no group and its changes not
    /// stopped by a failure of its log nor a try to open it again owed
    /// (RULES.md D3820), or a checkpoint's or maintenance's turn cannot be
    /// taken.
    pub(in crate::db) fn end_service(&self, opening: &Opening, deed: &str) -> Result<()> {
        let current = self.snapshot()?;
        let stopped = current.tx.stopped_by().is_some() || self.reopen_marked();
        if current.tx.held().is_none() && !stopped {
            return Err(api(format!("[DESIGN] RULES.md D57, D3820: a database serving is deposed, or its log failed, before {deed}")));
        }
        let files = self.files()?;
        // No checkpoint nor maintenance of the service ending meanwhile.
        let _checkpoint = files.as_ref().map(|files| files.checkpointer.taking.take("a checkpoint")).transpose()?;
        let _maintenance = self.background().maintenance_turn.take("maintenance")?;
        if let Some(files) = &files {
            lock(&files.held)?.take();
        }
        // [DESIGN] RULES.md D3824. Its files make none of the database's own
        // from now on, as the next service makes them.
        current.tx.files_end().end();
        // [DESIGN] RULES.md D3701. Its data file's pool gives its share of
        // the budget back, so the next service's, sized of the same limit,
        // is made beside the frames it still holds until it is dropped. A
        // pool made of a count of frames holds no share, and keeps its size.
        if let Some((data, _)) = current.rekey.data() {
            let _kept = data.resize(0);
        }
        let mut fresh = State {
            generation: current.generation.saturating_add(1),
            tx: Arc::new(Transactions::default()),
            sequences: Arc::default(),
            system: current.system.clone(),
            ..(*opening.state).clone()
        };
        // [DESIGN] RULES.md D3321. A node's values are in no image nor
        // log, so those set since the first opening are carried over.
        fresh.settings.take_node_values(&current.settings);
        // [DESIGN] RULES.md D3460. Nor are the shares of the memory limit
        // the budget follows, so the budget, pool and cache keep them.
        fresh.follow_defaults()?;
        drop(current);
        self.restart_service(fresh)
    }

    /// \[DESIGN\] Closes it holding no files, as a try to open it again in
    /// place that failed part way leaves it, a full disk failing it
    /// (RULES.md D57). That try gave its files up, so it is marked closed
    /// alone. Opened again from its directory, it recovers from its last
    /// checkpoint.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was never opened from its files.
    pub(in crate::db) fn close_given_up(&self) -> Result<()> {
        self.first_opening("is closed")?;
        self.mark_closed();
        Ok(())
    }

    /// Retired before, the database is retired still. Its replica was
    /// removed from its group, and it serves nothing until the server is
    /// stopped, opened again or not (RULES.md D57). The handle keeps the
    /// retirement (`mark_retired`), so neither a deposition nor a try to
    /// open it again that failed part way loses it.
    pub(in crate::db) fn stay_retired(&self) -> Result<()> {
        if self.marked_retired() {
            self.snapshot()?.tx.hold(Some(Held::Retired));
        }
        Ok(())
    }
}

/// Whether `read` is a record at or before `through`, or an error.
fn within(read: &Result<(Lsn, Vec<u8>)>, through: Lsn) -> bool {
    match read {
        Ok((at, _)) => *at <= through,
        Err(_) => true,
    }
}

/// Whether `read` is the checkpoint record ending the checkpoint holding
/// every record before `through`, or one after it.
fn ends_image(read: &Result<(Lsn, Record)>, through: Lsn) -> bool {
    let Ok((at, record)) = read else { return false };
    *at >= through && matches!(record.change, Change::Checkpoint)
}

/// Whether recovery from the checkpoint holding every record before
/// `through` reads `read`. It does so of a record before it, an entry the
/// checkpoint logged, or an error.
fn of_image(read: &Result<(Lsn, Record)>, through: Lsn) -> bool {
    let Ok((at, record)) = read else { return true };
    if *at < through {
        return true;
    }
    if let Change::Stale { through: named, .. } = &record.change {
        return *named == through;
    }
    false
}
