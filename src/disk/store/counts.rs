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
}

// Unit tests of the counts of a store's calls (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::MemoryTarget;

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
}
