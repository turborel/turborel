//! \[EXTENSION\] What a store's file system counts of its work, as
//! INFORMATION_SCHEMA.SERVER shows it (RULES.md D3542). Its cache counts
//! the bytes it holds and its hits and misses (`cache.rs`). Every call the
//! file system makes of the store goes through `Counted`, which counts the
//! objects read, put, listed and removed, and the bytes put, each on an
//! atomic of its own that the call adds to with no lock.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::backup::target::BackupTarget;
use crate::error::Result;

/// \[EXTENSION\] What a store's file system counted, read at one moment
/// (RULES.md D3542).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreCounts {
    /// The bytes its cache holds now, clean and unsynced.
    pub cache_bytes: u64,
    /// The chunks and leaves its cache found held.
    pub cache_hits: u64,
    /// Those it did not, read from the store.
    pub cache_misses: u64,
    /// The reads of an object of the store.
    pub gets: u64,
    /// The objects put whole.
    pub puts: u64,
    /// The bytes written to objects being put.
    pub bytes_put: u64,
    /// The listings of the store's objects by prefix.
    pub lists: u64,
    /// The objects removed.
    pub deletes: u64,
}

/// The counts of the calls made of a store.
#[derive(Default)]
struct Calls {
    gets: AtomicU64,
    puts: AtomicU64,
    bytes_put: AtomicU64,
    lists: AtomicU64,
    deletes: AtomicU64,
}

/// \[EXTENSION\] A store whose calls are counted, as the module says.
pub(crate) struct Counted {
    inner: Arc<dyn BackupTarget>,
    calls: Calls,
}

/// Adds `n` to `count`.
fn add(count: &AtomicU64, n: u64) {
    count.fetch_add(n, Ordering::Relaxed);
}

impl Counted {
    /// `inner`, counted from now on.
    pub(crate) fn over(inner: Arc<dyn BackupTarget>) -> Counted {
        Counted { inner, calls: Calls::default() }
    }

    /// The counts of its calls, the cache's left 0.
    pub(crate) fn now(&self) -> StoreCounts {
        let read = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let c = &self.calls;
        StoreCounts {
            gets: read(&c.gets),
            puts: read(&c.puts),
            bytes_put: read(&c.bytes_put),
            lists: read(&c.lists),
            deletes: read(&c.deletes),
            ..StoreCounts::default()
        }
    }
}

impl BackupTarget for Counted {
    fn location(&self) -> String {
        self.inner.location()
    }
    fn begin(&self, name: &str) -> Result<u64> {
        self.inner.begin(name)
    }
    fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
        self.inner.write(upload, bytes)?;
        add(&self.calls.bytes_put, u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        Ok(())
    }
    fn finish(&self, upload: u64) -> Result<()> {
        self.inner.finish(upload)?;
        add(&self.calls.puts, 1);
        Ok(())
    }
    fn abandon(&self, upload: u64) -> Result<()> {
        self.inner.abandon(upload)
    }
    fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
        add(&self.calls.gets, 1);
        self.inner.read(name, offset, max)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        add(&self.calls.lists, 1);
        self.inner.list(prefix)
    }
    fn remove(&self, name: &str) -> Result<()> {
        add(&self.calls.deletes, 1);
        self.inner.remove(name)
    }
    fn size(&self, name: &str) -> Result<u64> {
        self.inner.size(name)
    }
    /// The store it counts says whether a copy lasts there, so a compute
    /// node's store still refuses one (RULES.md D3550).
    fn admits_copy(&self) -> Result<()> {
        self.inner.admits_copy()
    }
    /// The store it counts makes a copy elsewhere if it does, so a compute
    /// node's copy is still its page node's range (RULES.md D3730).
    fn copy_elsewhere(
        &self,
        dir: &std::path::Path,
        copy: &std::path::Path,
        target: &crate::backup::seed::RecoveryTarget,
    ) -> Option<Result<crate::db::backup::CopyReport>> {
        self.inner.copy_elsewhere(dir, copy, target)
    }
    /// The store it counts says whether it keeps the history (RULES.md
    /// D3736).
    fn keeps_history(&self) -> bool {
        self.inner.keeps_history()
    }
}

// Unit tests of the counts of a store's calls (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::backup::MemoryTarget;
    use crate::backup::seed::RecoveryTarget;
    use crate::log::Lsn;

    /// Verifies: [DESIGN] RULES.md D3542. Each read, list and removal of
    /// the store counts one, each object put whole counts one with the
    /// bytes written to it, and an upload abandoned counts no put.
    #[test]
    fn a_stores_calls_are_counted() {
        let store = Counted::over(Arc::new(MemoryTarget::new("memory:counted")));
        let upload = store.begin("a").unwrap();
        store.write(upload, b"abc").unwrap();
        store.write(upload, b"de").unwrap();
        store.finish(upload).unwrap();
        let dropped = store.begin("b").unwrap();
        store.abandon(dropped).unwrap();
        assert_eq!(store.read("a", 0, 10).unwrap(), b"abcde");
        assert_eq!(store.list("").unwrap(), ["a"]);
        store.remove("a").unwrap();
        let counts = store.now();
        let want = StoreCounts { gets: 1, puts: 1, bytes_put: 5, lists: 1, deletes: 1, ..StoreCounts::default() };
        assert_eq!(counts, want);
    }

    /// A store that keeps no copy, as a compute node's does (RULES.md
    /// D3550), over a target in memory for every other call.
    struct Keepless(MemoryTarget);

    impl BackupTarget for Keepless {
        fn location(&self) -> String {
            self.0.location()
        }
        fn begin(&self, name: &str) -> Result<u64> {
            self.0.begin(name)
        }
        fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
            self.0.write(upload, bytes)
        }
        fn finish(&self, upload: u64) -> Result<()> {
            self.0.finish(upload)
        }
        fn abandon(&self, upload: u64) -> Result<()> {
            self.0.abandon(upload)
        }
        fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
            self.0.read(name, offset, max)
        }
        fn list(&self, prefix: &str) -> Result<Vec<String>> {
            self.0.list(prefix)
        }
        fn remove(&self, name: &str) -> Result<()> {
            self.0.remove(name)
        }
        fn admits_copy(&self) -> Result<()> {
            Err(crate::error::SqlError::new(crate::error::Code::Unsupported, "keeps no copy"))
        }
        fn copy_elsewhere(
            &self,
            _dir: &std::path::Path,
            copy: &std::path::Path,
            _target: &crate::backup::seed::RecoveryTarget,
        ) -> Option<Result<crate::db::backup::CopyReport>> {
            let made = crate::db::backup::CopyReport { checkpoint: Lsn(1), branch: Lsn(2), records: 3, timeline: 4 };
            (copy == std::path::Path::new("/elsewhere")).then_some(Ok(made))
        }
        fn keeps_history(&self) -> bool {
            false
        }
    }

    /// Verifies: [DESIGN] RULES.md D3542, D3550. A store counted says
    /// whether a copy lasts as the store beneath it does, refusing one where
    /// that store keeps none and admitting one where it does.
    ///
    /// Regression test (R-TEST-7). The count took the trait's default and
    /// admitted every copy, so a compute node made a copy it then lost.
    #[test]
    fn a_counted_store_admits_a_copy_as_its_store_does() {
        let refusing = Counted::over(Arc::new(Keepless(MemoryTarget::new("memory:keepless"))));
        assert_eq!(refusing.admits_copy().err().map(|e| e.code), Some(crate::error::Code::Unsupported));
        let keeping = Counted::over(Arc::new(MemoryTarget::new("memory:keeping")));
        assert!(keeping.admits_copy().is_ok());
    }

    /// Verifies: [EXTENSION] RULES.md D3730, D3736. A store counted makes a
    /// copy elsewhere as the store beneath it does, and keeps the history
    /// as it does, so a compute node's copy is still made by its page node
    /// and its history is not counted where none is kept.
    ///
    /// Regression test (R-TEST-7), of the kind D3550's was: a count that
    /// took the trait's defaults would make the copy in memory and count a
    /// history that is never kept.
    #[test]
    fn a_counted_store_copies_elsewhere_and_keeps_history_as_its_store_does() {
        let elsewhere = Counted::over(Arc::new(Keepless(MemoryTarget::new("memory:elsewhere"))));
        let made = elsewhere.copy_elsewhere(Path::new("/db"), Path::new("/elsewhere"), &RecoveryTarget::End);
        assert_eq!(made.map(|m| m.map(|r| r.timeline).ok()), Some(Some(4)));
        assert!(elsewhere.copy_elsewhere(Path::new("/db"), Path::new("/other"), &RecoveryTarget::End).is_none());
        assert!(!elsewhere.keeps_history());
        let keeping = Counted::over(Arc::new(MemoryTarget::new("memory:keeping-history")));
        assert!(keeping.copy_elsewhere(Path::new("/db"), Path::new("/elsewhere"), &RecoveryTarget::End).is_none());
        assert!(keeping.keeps_history());
    }
}
