//! A store that fails as a test says (RULES.md D1544). It counts what is
//! read and written, and after a given number of changes, each a put
//! finished or an object removed, it dies as a process does: that change
//! and every call after fail, and nothing it was given is kept. The store
//! under it is then opened by a new process, as after a crash there.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use turborel::backup::BackupTarget;
use turborel::error::{Code, Result, SqlError};

/// No change fails.
const NEVER: u64 = u64::MAX;

/// A store over another that fails as the module says.
pub struct FaultStore {
    inner: Arc<dyn BackupTarget>,
    /// The changes it makes before it dies.
    left: AtomicU64,
    dead: AtomicBool,
    /// Whether a read fails, though the process lives.
    failing_reads: AtomicBool,
    changes: AtomicU64,
    reads: AtomicU64,
    read_bytes: AtomicU64,
}

impl FaultStore {
    /// A store over `inner` that never fails until told.
    pub fn new(inner: Arc<dyn BackupTarget>) -> Arc<FaultStore> {
        Arc::new(FaultStore {
            inner,
            left: AtomicU64::new(NEVER),
            dead: AtomicBool::new(false),
            failing_reads: AtomicBool::new(false),
            changes: AtomicU64::new(0),
            reads: AtomicU64::new(0),
            read_bytes: AtomicU64::new(0),
        })
    }

    /// Dies at the change after the next `n`.
    pub fn die_after(&self, n: u64) {
        self.left.store(n, Ordering::SeqCst);
    }

    /// Fails each read while `failing`, as a store out of reach does.
    pub fn fail_reads(&self, failing: bool) {
        self.failing_reads.store(failing, Ordering::SeqCst);
    }

    /// Whether it died.
    pub fn died(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    /// The changes made, the reads served, and their bytes.
    pub fn counts(&self) -> (u64, u64, u64) {
        (self.changes.load(Ordering::SeqCst), self.reads.load(Ordering::SeqCst), self.read_bytes.load(Ordering::SeqCst))
    }

    /// Fails if it died.
    fn alive(&self) -> Result<()> {
        if self.died() { Err(SqlError::new(Code::Io, "[DESIGN] RULES.md D1544: the fault store died")) } else { Ok(()) }
    }

    /// Counts one change, failing it and dying if none is left.
    fn change(&self) -> Result<()> {
        self.alive()?;
        let left = self.left.load(Ordering::SeqCst);
        if left == 0 {
            self.dead.store(true, Ordering::SeqCst);
            return self.alive();
        }
        if left != NEVER {
            self.left.store(left - 1, Ordering::SeqCst);
        }
        self.changes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl BackupTarget for FaultStore {
    fn location(&self) -> String {
        self.inner.location()
    }
    fn begin(&self, name: &str) -> Result<u64> {
        self.alive()?;
        self.inner.begin(name)
    }
    fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
        self.alive()?;
        self.inner.write(upload, bytes)
    }
    fn finish(&self, upload: u64) -> Result<()> {
        if let Err(e) = self.change() {
            let _ = self.inner.abandon(upload);
            return Err(e);
        }
        self.inner.finish(upload)
    }
    fn abandon(&self, upload: u64) -> Result<()> {
        self.inner.abandon(upload)
    }
    fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
        self.alive()?;
        if self.failing_reads.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Io, "[DESIGN] RULES.md D1544: the fault store fails its reads"));
        }
        let bytes = self.inner.read(name, offset, max)?;
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.read_bytes.fetch_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX), Ordering::SeqCst);
        Ok(bytes)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        self.alive()?;
        self.inner.list(prefix)
    }
    fn remove(&self, name: &str) -> Result<()> {
        self.change()?;
        self.inner.remove(name)
    }
}

/// Verifies: [DESIGN] RULES.md D1544. The fault store counts its changes
/// and reads, and dies at the change it is told, after which every call
/// fails and nothing more is kept; its reads fail while told to.
#[test]
fn the_fault_store_dies_where_it_is_told() {
    let inner: Arc<dyn BackupTarget> = Arc::new(turborel::backup::MemoryTarget::new("memory:f"));
    let store = FaultStore::new(Arc::clone(&inner));
    let put = |name: &str| -> Result<()> {
        let u = store.begin(name)?;
        store.write(u, b"x")?;
        store.finish(u)
    };
    put("a").unwrap();
    assert_eq!(store.read("a", 0, 9).unwrap(), b"x");
    store.fail_reads(true);
    assert_eq!(store.read("a", 0, 9).unwrap_err().code, Code::Io);
    store.fail_reads(false);
    store.die_after(1);
    put("b").unwrap();
    assert_eq!(put("c").unwrap_err().code, Code::Io);
    assert!(store.died());
    assert_eq!(store.list("").unwrap_err().code, Code::Io);
    assert_eq!(inner.list("").unwrap(), ["a", "b"], "the change it died at is not kept");
    assert_eq!(store.counts(), (2, 1, 1));
}
