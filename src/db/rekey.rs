//! \[DESIGN\] The sweep that writes a database's files again in the
//! formats its settings name now (RULES.md D48). Once STORAGE.ENCODINGS or
//! STORAGE.CHECKSUM_KEY changes, every file writes in the new formats
//! (`Database::tell_formats`), and what was written before is read as it
//! was. So the data file holds pages in the old formats until each is
//! written again, and the old key cannot be retired until then.
//!
//! The job `turborel-rekey` (`db/background.rs`) walks the data file's
//! pages in runs, first to last. It has each page still in other formats
//! written again as it is (`BufferPool::rewrite_behind`). The pace is
//! STORAGE.REKEY_BYTES_PER_SECOND, a tenth of a second's worth per run and
//! at least a page, so the database's own work is slowed little. A pace of
//! 0 pauses it. The walk starts again from the first page whenever the
//! formats change under it.
//!
//! At the walk's end the data file is settled. Its header is written again
//! naming the formats every page is in (`BufferPool::settle_formats`). A
//! checkpoint then writes the pages held back, commits the shadowed data
//! file, and truncates the log's segments before it. A second checkpoint
//! follows if a segment in the old formats held the first one's position.
//! The header alone records the sweep. While it names other formats than
//! the settings do, the sweep is needed, so it resumes across opens.
//!
//! The files are settled once the data file is and no log segment or
//! catalog file is in other formats. That is told once as
//! `Event::FormatsSettled`, after the checkpoint that made it so.
//! INFORMATION_SCHEMA.FILE_FORMATS shows what is still behind
//! (`system/formats.rs`). The old key or encoding may then leave the
//! keyring or the registrations. A plug-in's own files under `plugins/` and
//! a replica's journal are not swept. `Database::rekey` runs the whole
//! sweep at once, for `turboreld rekey` and tests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::stores::CatalogStore;
use super::{Database, State};
use crate::diagnostics::Event;
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::Formats;
use crate::error::Result;
use crate::settings::{ENCODINGS, REKEY_BYTES_PER_SECOND};
use crate::sync::lock_builtin;
use crate::threads::Turn;
use crate::value::Value;

/// \[DESIGN\] The runs the sweep makes a second at most. Each writes a tenth
/// of STORAGE.REKEY_BYTES_PER_SECOND, so the pool is never asked for more
/// at once.
const RUNS_PER_SECOND: u64 = 10;
/// \[DESIGN\] The time between two runs, a second over `RUNS_PER_SECOND`.
const BETWEEN_RUNS: Duration = Duration::from_millis(100);

/// \[DESIGN\] What the sweep keeps between its runs. That is the data file
/// and the catalog store, once the database is opened from its files, and
/// the walk under way.
pub(crate) struct Rekey {
    data: Mutex<Option<(Arc<BufferPool>, FileId)>>,
    catalog: Mutex<Option<Arc<dyn CatalogStore>>>,
    walk: Mutex<Walk>,
    /// Whether the files' settling is still to be told. It is set as the
    /// data file is found behind, and cleared as the files are told settled.
    untold: AtomicBool,
    /// Taken while a run is made, so runs take turns.
    turn: Turn,
}

/// The walk over the data file. It holds the formats it writes pages again
/// in, and the page it looks at next.
#[derive(Default)]
struct Walk {
    target: Option<Formats>,
    next: u64,
}

/// \[DESIGN\] A kind of file of the database, and how much of it is
/// still in other formats than the settings name (RULES.md D48).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatsBehind {
    /// DATA, LOG or CATALOG.
    pub kind: &'static str,
    /// Of DATA, the pages the sweep has not looked at since the formats
    /// changed. Of LOG, the segments in other formats. Of CATALOG, 1 if its
    /// file is in other formats.
    pub behind: u64,
    /// Whether the file is wholly in the formats the settings name.
    pub settled: bool,
}

impl Default for Rekey {
    fn default() -> Rekey {
        Rekey {
            data: Mutex::new(None),
            catalog: Mutex::new(None),
            walk: Mutex::default(),
            untold: AtomicBool::new(false),
            turn: Turn::default(),
        }
    }
}

impl Rekey {
    /// The files the sweep works on, as the database is opened from them.
    pub(super) fn attach(&self, data: Option<(Arc<BufferPool>, FileId)>, catalog: Arc<dyn CatalogStore>) {
        *lock_builtin(&self.data) = data;
        *lock_builtin(&self.catalog) = Some(catalog);
        *lock_builtin(&self.walk) = Walk::default();
        self.untold.store(false, Ordering::Release);
    }

    /// The data file, if the database is opened from its files.
    pub(in crate::db) fn data(&self) -> Option<(Arc<BufferPool>, FileId)> {
        lock_builtin(&self.data).clone()
    }

    /// Whether the data file's header names other formats than its pages
    /// take now, so that the sweep is needed.
    fn data_behind(&self) -> Result<bool> {
        let Some((pool, file)) = self.data() else { return Ok(false) };
        let (current, settled) = pool.formats_of(file)?;
        Ok(current != settled)
    }

    /// The walk's next page. The walk starts again if the formats are not
    /// those it was writing pages again in.
    fn resume(&self, current: &Formats) -> u64 {
        let mut walk = lock_builtin(&self.walk);
        if walk.target.as_ref() != Some(current) {
            *walk = Walk { target: Some(current.clone()), next: 0 };
            self.untold.store(true, Ordering::Release);
        }
        walk.next
    }
}

impl State {
    /// \[DESIGN\] Each kind of file of the database kept in a directory,
    /// and how much of it is still in other formats than the settings name
    /// (RULES.md D48). A database kept in memory has none.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the data file is not registered with its pool.
    pub(crate) fn formats_behind(&self) -> Result<Vec<FormatsBehind>> {
        let Some((pool, file)) = self.rekey.data() else { return Ok(Vec::new()) };
        let (current, settled) = pool.formats_of(file)?;
        let pages = if current == settled {
            0
        } else {
            let walk = lock_builtin(&self.rekey.walk);
            let next = if walk.target.as_ref() == Some(&current) { walk.next } else { 0 };
            pool.page_count(file)?.0.saturating_sub(next)
        };
        let segments = self.log.as_ref().map_or(0, |log| log.formats_behind());
        let files = lock_builtin(&self.rekey.catalog).as_ref().map_or(0, |catalog| catalog.formats_behind());
        Ok(vec![
            FormatsBehind { kind: "DATA", behind: pages, settled: current == settled },
            FormatsBehind { kind: "LOG", behind: segments, settled: segments == 0 },
            FormatsBehind { kind: "CATALOG", behind: files, settled: files == 0 },
        ])
    }
}

/// The sweep's work as a job. It makes one run and says when to run again.
/// That is a tenth of a second later while pages are left to look at. Once
/// none is left, or STORAGE.REKEY_BYTES_PER_SECOND is 0, it waits until
/// asked.
///
/// # Errors
///
/// The run's.
pub(super) fn rekeyed(db: &Database) -> Result<Option<Duration>> {
    let st = db.snapshot()?;
    let _turn = st.rekey.turn.take("the sweep")?;
    Ok(db.rekey_run(&st)?.then_some(BETWEEN_RUNS))
}

impl Database {
    /// \[DESIGN\] Writes again, now, the data file's pages still in other
    /// formats than STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name, until
    /// none is left. Then settles the file in them with a checkpoint (see
    /// `db/rekey.rs`). This is what `turborel-rekey` does in its own time.
    /// It does nothing to a database kept in memory, or one settled
    /// already.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or if this is called from
    /// within the sweep. The errors of reading or writing its pages, or of
    /// the checkpoint.
    pub fn rekey(&self) -> Result<()> {
        let st = self.snapshot()?;
        let _turn = st.rekey.turn.take("the sweep")?;
        while self.rekey_run(&st)? {}
        Ok(())
    }

    /// One run of the sweep. Says whether another is to follow.
    fn rekey_run(&self, st: &State) -> Result<bool> {
        let Some((pool, file)) = st.rekey.data() else { return Ok(false) };
        if !st.rekey.data_behind()? {
            return Ok(false);
        }
        let (current, _) = pool.formats_of(file)?;
        let from = st.rekey.resume(&current);
        let rate = u64::try_from(st.settings.integer(REKEY_BYTES_PER_SECOND)).unwrap_or_default();
        if rate == 0 {
            return Ok(false);
        }
        let (pages, page_size) = pool.page_count(file)?;
        let page = u64::try_from(page_size).unwrap_or(u64::MAX);
        let count = rate.checked_div(page.max(1)).unwrap_or_default().checked_div(RUNS_PER_SECOND).unwrap_or_default().max(1);
        let (next, _) = pool.rewrite_behind(file, from, count)?;
        lock_builtin(&st.rekey.walk).next = next;
        if next < pages {
            return Ok(true);
        }
        if pool.settle_formats(file, &current)? {
            self.checkpoint()?;
            // A log segment in the old formats may hold the position the
            // checkpoint began at. It was begun before the checkpoint's own
            // record, so only the next checkpoint truncates it.
            if st.log.as_ref().is_some_and(|log| log.formats_behind() > 0) {
                self.checkpoint()?;
            }
        }
        Ok(false)
    }

    /// Asks for the sweep if the data file is in other formats than the
    /// settings name, as the database is opened or the formats change
    /// (`Database::tell_formats`).
    pub(super) fn rekey_if_behind(&self) -> Result<()> {
        let st = self.snapshot()?;
        if st.rekey.data_behind()? {
            st.rekey.untold.store(true, Ordering::Release);
            self.request_rekey();
        }
        Ok(())
    }

    /// Tells `Event::FormatsSettled` once every file is in the formats
    /// the settings name, after the checkpoint that made it so. It tells it
    /// once, until they change again.
    pub(super) fn tell_if_settled(&self) {
        let Ok(st) = self.snapshot() else { return };
        if !st.rekey.untold.load(Ordering::Acquire) {
            return;
        }
        let Ok(behind) = st.formats_behind() else { return };
        if behind.is_empty() || behind.iter().any(|b| !b.settled) {
            return;
        }
        if st.rekey.untold.swap(false, Ordering::AcqRel) {
            let Some((pool, file)) = st.rekey.data() else { return };
            let Ok((current, _)) = pool.formats_of(file) else { return };
            let encodings = if let Value::Char(s) = st.settings.get(ENCODINGS) { s.to_string() } else { String::new() };
            self.emit(&Event::FormatsSettled { encodings, checksum_key: current.key });
        }
    }
}
