//! A log that watches another, for the suites to see what a database
//! asks of its log, and to make its appends or syncs fail (`logs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use turborel::disk::encoding::Pipeline;
use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError};
use turborel::hash::HashFunction;
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};

/// A log over another, `inner`, that records which positions were synced
/// and the durabilities it is told (`Log::set_durability`). It passes every
/// call on to `inner`, so it answers as `inner` does. It fails its appends
/// or syncs while told to.
pub struct Watched {
    /// The log it watches.
    pub inner: Arc<dyn Log>,
    /// The positions synced, in order.
    pub synced: Mutex<Vec<Lsn>>,
    /// Whether appends fail.
    pub fail_appends: AtomicBool,
    /// Whether syncs fail.
    pub fail_syncs: AtomicBool,
    /// Whether it says it is durable.
    pub durable: bool,
    /// Whether it says it is durable as `inner` does, not as `durable` does.
    pub follows: bool,
    /// The durabilities it was told, in order.
    pub told: Mutex<Vec<Durability>>,
    /// Appends that still succeed before the rest fail, if set.
    pub appends_left: Mutex<Option<usize>>,
    /// Of each run of records appended together (`Log::append_all`), how
    /// many it held, in order.
    pub runs: Mutex<Vec<usize>>,
}

impl Watched {
    /// It over `inner`, saying it is not durable.
    pub fn over(inner: Arc<dyn Log>) -> Watched {
        Watched {
            inner,
            synced: Mutex::default(),
            fail_appends: AtomicBool::default(),
            fail_syncs: AtomicBool::default(),
            durable: false,
            follows: false,
            told: Mutex::default(),
            appends_left: Mutex::default(),
            runs: Mutex::default(),
        }
    }

    /// A sync through `through` noted, or failed while syncs fail.
    fn noted_sync(&self, through: Lsn) -> Result<()> {
        if self.fail_syncs.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Io, "injected: the log cannot sync"));
        }
        self.synced.lock().unwrap().push(through);
        Ok(())
    }
}

/// It over a memory log.
impl Default for Watched {
    fn default() -> Watched {
        Watched::over(Arc::new(MemoryLog::new()))
    }
}

impl Log for Watched {
    fn capabilities(&self) -> LogCapabilities {
        if self.follows { self.inner.capabilities() } else { LogCapabilities { durable: self.durable } }
    }
    fn set_durability(&self, durability: Durability) {
        self.told.lock().unwrap().push(durability);
        self.inner.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let mut left = self.appends_left.lock().unwrap();
        if self.fail_appends.load(Ordering::SeqCst) || *left == Some(0) {
            return Err(SqlError::new(Code::Io, "injected: the log cannot append"));
        }
        if let Some(n) = left.as_mut() {
            *n -= 1;
        }
        drop(left);
        self.inner.append(record)
    }
    fn append_all(&self, records: &[Vec<u8>]) -> Result<Vec<Lsn>> {
        if self.fail_appends.load(Ordering::SeqCst) || self.appends_left.lock().unwrap().is_some() {
            // The run fails part way, as `append` of each fails.
            return records.iter().map(|record| self.append(record)).collect();
        }
        self.runs.lock().unwrap().push(records.len());
        self.inner.append_all(records)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.noted_sync(through)?;
        self.inner.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.inner.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.inner.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.inner.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.inner.bytes_between(from, to)
    }
    fn confirm_reads(&self) -> Result<()> {
        self.inner.confirm_reads()
    }
    fn set_formats(&self, hash: Arc<dyn HashFunction>, pipeline: Pipeline) {
        self.inner.set_formats(hash, pipeline);
    }
    fn formats_behind(&self) -> u64 {
        self.inner.formats_behind()
    }
    fn sync_reached(&self, through: Lsn) -> Result<Lsn> {
        self.noted_sync(through)?;
        self.inner.sync_reached(through)
    }
    fn buffers(&self) -> bool {
        self.inner.buffers()
    }
    fn write_buffered(&self) -> Result<()> {
        self.inner.write_buffered()
    }
    fn reconfigure(&self, record: &[u8], members: &[(u32, String)]) -> Result<Lsn> {
        self.inner.reconfigure(record, members)
    }
    fn committed(&self) -> Lsn {
        self.inner.committed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A memory log that says it buffers, knows records committed through
    /// 7, holds 3 files in older formats, and makes 5 more records durable
    /// than each sync asks.
    struct Telling(MemoryLog);

    impl Log for Telling {
        fn capabilities(&self) -> LogCapabilities {
            self.0.capabilities()
        }
        fn append(&self, record: &[u8]) -> Result<Lsn> {
            self.0.append(record)
        }
        fn sync(&self, through: Lsn) -> Result<()> {
            self.0.sync(through)
        }
        fn sync_reached(&self, through: Lsn) -> Result<Lsn> {
            self.0.sync(through)?;
            Ok(Lsn(through.0 + 5))
        }
        fn read_from(&self, from: Lsn) -> Records<'_> {
            self.0.read_from(from)
        }
        fn truncate_before(&self, before: Lsn) -> Result<()> {
            self.0.truncate_before(before)
        }
        fn end(&self) -> Lsn {
            self.0.end()
        }
        fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
            self.0.bytes_between(from, to)
        }
        fn buffers(&self) -> bool {
            true
        }
        fn committed(&self) -> Lsn {
            Lsn(7)
        }
        fn formats_behind(&self) -> u64 {
            3
        }
    }

    /// Verifies: [DESIGN] RULES.md R-TEST-10, `Watched` answers as the log it
    /// watches. It passes on whether that log buffers, where its records
    /// are known committed, its files in older formats and how far a sync
    /// reached, and it notes the sync. This is a regression test. `Watched`
    /// once answered these by the trait's defaults.
    #[test]
    fn a_watched_log_answers_as_the_log_it_watches() {
        let watched = Watched::over(Arc::new(Telling(MemoryLog::new())));
        let at = watched.append(b"r").unwrap();
        assert!(watched.buffers());
        assert_eq!(watched.committed(), Lsn(7));
        assert_eq!(watched.formats_behind(), 3);
        assert_eq!(watched.sync_reached(at).unwrap(), Lsn(at.0 + 5));
        assert_eq!(*watched.synced.lock().unwrap(), [at]);
    }
}
