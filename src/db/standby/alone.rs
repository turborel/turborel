//! \[DESIGN\] A database kept by no group, opened again in place once a
//! failure of its log stopped its changes (RULES.md D3820). A write or sync
//! of its log that failed, as a full disk fails one, stops its changes
//! until it is opened again and recovered from what its log holds (D25).
//! Nothing but opening it again takes changes again, as what the log held
//! may be lost. So it is opened again here as a replica's database is
//! (`standby/reopen.rs`), the same handle with its jobs, settings and
//! sinks, from how it was first opened. It recovers from its whole log, as
//! it would after a crash, and serves. A commit in doubt is committed if
//! its record reached the disk and rolled back if not. A session begun
//! before is refused from then on (SQLCODE -919, SQLSTATE 08006), and a
//! login is refused while it is opened again (SQLSTATE 08T02).
//!
//! \[DESIGN\] It is tried only once its directory has room for what the
//! log writes ahead of its records (`ROOM`), which a file made, written and
//! synced in its directory shows. Until then it serves reads and refuses
//! changes as its failed log refused them (SQLCODE -915), rather than
//! giving up its files for a try the disk would fail. A try that fails all
//! the same leaves its files given up, as a replica's does, and logins
//! refused, until a try opens it.
//!
//! \[DESIGN\] A program asks for it (`Database::reopen_when_stopped`), as
//! the server does for each database it opens as itself. Then a job of the
//! database's, `turborel-reopen`, looks each `LOOK` whether its changes
//! stopped, and tries at once. After a try that fails it waits, capped
//! exponential back-off with full jitter (RULES.md D3825): the wait after
//! the n-th failed try in a row is drawn uniformly from `FLOOR` to its
//! ceiling, `BASE` times 2 to the n - 1, held to `CAP`. So the first wait
//! is from 0.1 s to 1 s, the second to 2 s, the third to 4 s, and from the
//! seventh on to 64 s, no wait shorter than 0.1 s nor longer than 64 s, and
//! about half the ceiling on average. The draw spreads the tries of the
//! databases one full disk stopped together, so they do not all probe it
//! and open again in step. Once the database has run `CAP` unstopped the
//! ceiling begins again from `BASE`. A program may also try itself
//! (`Database::reopen_if_stopped`).

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::super::files::Mode;
use super::super::{Database, State};
use crate::diagnostics::Event;
use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::error::{Result, SqlError};
use crate::files::the_databases;
use crate::log::DEFAULT_FILL_AHEAD;
use crate::threads::BackgroundJob;
use crate::vector::random::Random;

/// \[DESIGN\] The label of the job and thread that opens a database again
/// once its log failed (RULES.md D3820).
const REOPEN_LABEL: &str = "turborel-reopen";

/// \[DESIGN\] (RULES.md D3940) How often the job looks whether the
/// database's changes stopped, a second, the pace of the database's other
/// watching jobs (`background::WATCH`). What it waits for, room freed on
/// a disk, an operator makes, so a second is felt as at once. A look reads
/// whether the changes stopped, and the dearer check of room is made only
/// by the tries, which back off.
const LOOK: Duration = Duration::from_secs(1);

/// \[DESIGN\] The ceiling of the first wait after a failed try, which each
/// failed try after doubles (RULES.md D3825).
const BASE: Duration = Duration::from_secs(1);

/// \[DESIGN\] The most a ceiling grows to, so no wait is longer, and how
/// long the database runs unstopped before the ceiling begins again from
/// `BASE` (RULES.md D3825). It is the most a replica's driver waits
/// (D1429).
const CAP: Duration = Duration::from_secs(64);

/// \[DESIGN\] The least a wait is, so a draw near nothing does not try
/// again at once (RULES.md D3825).
const FLOOR: Duration = Duration::from_millis(100);

/// \[DESIGN\] The bytes a directory is to have room for before it is
/// opened again. They are what the log writes ahead of its records, so a
/// commit's sync does not grow its file (`DEFAULT_FILL_AHEAD`). A disk with
/// less room would refuse the first commit after again.
const ROOM: u64 = DEFAULT_FILL_AHEAD;

/// The file in the database's directory that shows it has room, made,
/// written, synced and removed. Its name is no file's the database lays
/// out (`db/files.rs`).
const ROOM_FILE: &str = "room";

impl Database {
    /// \[DESIGN\] Has the database opened again in place by a job of its
    /// own each time a failure of its log stops its changes, once its
    /// directory has room (RULES.md D3820), as the module's documentation
    /// tells. It is asked once; asked again it does nothing more. The job
    /// runs as JOBS.POLICY says.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn reopen_when_stopped(&self) -> Result<()> {
        let job = if let Some(job) = self.alone().job.get() {
            *job
        } else {
            let job = ReopenJob::new(Instant::now(), 0);
            let seeded = seed(&job.tries);
            job.tries.lock().unwrap_or_else(PoisonError::into_inner).random = Random::new(seeded);
            let added = self.add_job(Arc::new(job))?;
            *self.alone().job.get_or_init(|| added)
        };
        self.request_job(job, Duration::ZERO);
        Ok(())
    }

    /// \[DESIGN\] Opens the database again in place, if a failure of its
    /// log stopped its changes, or a try before failed part way, and it is
    /// kept in a directory by no group (RULES.md D3820). It tells whether it
    /// was opened again. One whose changes go on is left as it is.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is closed; SQLCODE -915 if its directory has no
    /// room yet, it then serving as before; as opening its files, after
    /// which it is given up and tried again, logins refused meanwhile.
    pub fn reopen_if_stopped(&self) -> Result<bool> {
        if !self.reopen_owed()? {
            return Ok(false);
        }
        self.has_room()?;
        // [DESIGN] RULES.md D3641. A try STORAGE.MAX_BYTES refused is told
        // to logins until a try opens it.
        self.reopened_alone().map_err(|refused| self.note_reopen_refused(refused))?;
        Ok(true)
    }

    /// Whether it is owed opening again, as `reopen_if_stopped` says.
    fn reopen_owed(&self) -> Result<bool> {
        let st = self.snapshot()?;
        if self.opening()?.is_none() || st.replicated() || st.tx.held().is_some() {
            return Ok(false);
        }
        Ok(stopped(&st) || self.reopen_marked())
    }

    /// Whether its directory has room for `ROOM` bytes, shown by a file
    /// made there, written, synced and removed.
    ///
    /// # Errors
    ///
    /// The file system's, as a full disk refuses the file (SQLCODE -915).
    fn has_room(&self) -> Result<()> {
        let opening = self.first_opening("is opened again")?;
        let path = opening.dir.join(ROOM_FILE);
        room_at(&*opening.fs, &path)
    }

    /// `reopen_if_stopped`'s work. The files of the service it ends are
    /// fenced before the new one opens them again, so a session or job of
    /// the old writes none of them over what the new writes (RULES.md
    /// D3821).
    fn reopened_alone(&self) -> Result<()> {
        let opening = self.first_opening("is opened again")?;
        self.mark_reopen(true);
        let registry = Arc::clone(&self.snapshot()?.files);
        self.end_service(&opening, "it is opened again")?;
        registry.fence_open(the_databases);
        self.open_managed(&opening.fs, &opening.dir, &opening.options, Mode::Serve)?;
        self.service_opened();
        self.mark_reopen(false);
        Ok(())
    }
}

/// Whether a failure of the log stopped `st`'s changes.
fn stopped(st: &State) -> bool {
    st.tx.stopped_by().is_some()
}

/// Shows that `fs` has room for `ROOM` bytes at `path`. A file a try cut
/// short left there is removed first.
fn room_at(fs: &dyn FileSystem, path: &Path) -> Result<()> {
    if fs.exists(path)? {
        fs.remove(path)?;
    }
    let file = fs.open(path, OpenMode::CreateNew)?;
    let zeros = vec![0_u8; usize::try_from(ROOM).unwrap_or(usize::MAX)];
    let written = file.write_all_at(&zeros, 0).and_then(|()| file.sync(Durability::Data));
    drop(file);
    // The file is removed whatever the write did, and its write's failure,
    // a full disk's, is the one told.
    let removed = fs.remove(path);
    written.and(removed)
}

/// \[DESIGN\] The job that opens a database again once its log failed
/// (RULES.md D3820), as the module's documentation tells.
struct ReopenJob {
    tries: Mutex<Tries>,
}

/// When the job may next try, the ceiling of the wait after that try, and
/// the sequence its waits are drawn from.
struct Tries {
    at: Instant,
    ceiling: Duration,
    random: Random,
}

impl ReopenJob {
    /// A job whose first try is due at `now`, its waits drawn from the
    /// sequence of `seed`.
    fn new(now: Instant, seed: u64) -> ReopenJob {
        ReopenJob { tries: Mutex::new(Tries { at: now, ceiling: BASE, random: Random::new(seed) }) }
    }

    /// Whether a try is due at `now` of a database owed opening again, and
    /// if so the wait after it drawn and noted, and its ceiling doubled up
    /// to `CAP` (RULES.md D3825). Of one not owed, the ceiling begins again
    /// from `BASE` once it has run `CAP` since a try was last due.
    fn due(&self, now: Instant, owed: bool) -> bool {
        let mut tries = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
        if !owed {
            if tries.at.checked_add(CAP).is_some_and(|calm| now > calm) {
                tries.at = now;
                tries.ceiling = BASE;
            }
            return false;
        }
        if now < tries.at {
            return false;
        }
        let ceiling = tries.ceiling;
        let wait = jittered(ceiling, &mut tries.random);
        tries.at = now.checked_add(wait).unwrap_or(now);
        tries.ceiling = ceiling.saturating_mul(2).min(CAP);
        true
    }

    /// How long until the job looks again from `now`: at the next try's
    /// time if it comes within a `LOOK`, so a wait drawn is kept to the
    /// millisecond, and else a `LOOK`.
    fn next_look(&self, now: Instant) -> Duration {
        let tries = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
        tries.at.saturating_duration_since(now).clamp(Duration::from_millis(1), LOOK)
    }
}

/// A wait drawn uniformly, to the millisecond, from `FLOOR` to `ceiling`,
/// full jitter (RULES.md D3825).
fn jittered(ceiling: Duration, random: &mut Random) -> Duration {
    let floor = millis(FLOOR);
    let span = millis(ceiling).saturating_sub(floor);
    let drawn = random.below(usize::try_from(span.saturating_add(1)).unwrap_or(usize::MAX));
    Duration::from_millis(floor.saturating_add(u64::try_from(drawn).unwrap_or(span)))
}

/// The whole milliseconds of `d`.
fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// \[DESIGN\] The seed of a job's waits, the clock's nanoseconds mixed with
/// where the job is, so two databases' jobs made in one instant draw apart
/// (RULES.md D3825). The sequence mixes it (SplitMix64), and nothing needs
/// it secret.
fn seed(job: &Mutex<Tries>) -> u64 {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let place = u64::try_from(std::ptr::from_ref(job).addr()).unwrap_or(0);
    u64::try_from(nanos & u128::from(u64::MAX)).unwrap_or(0) ^ place.rotate_left(32)
}

impl BackgroundJob for ReopenJob {
    fn label(&self) -> &'static str {
        REOPEN_LABEL
    }

    /// A try that fails is told as a `Failed` event and tried again, and
    /// the job looks again at the next try's time, or a `LOOK` later.
    /// Closed, it looks no more.
    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        let Ok(owed) = db.reopen_owed() else { return Ok(None) };
        if self.due(Instant::now(), owed)
            && let Err(e) = db.reopen_if_stopped()
        {
            let why = format!("[DESIGN] RULES.md D3820: the database could not be opened again yet, and is tried again: {}", e.described());
            db.emit(&Event::Failed(SqlError::new(e.code, why).with_state(e.sqlstate())));
        }
        Ok(Some(self.next_look(Instant::now())))
    }
}

// Unit tests of when the job tries (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
