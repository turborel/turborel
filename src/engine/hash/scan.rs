//! \[DESIGN\] Scans of a linear hash table (`engine/hash.rs`), a bucket at
//! a time, so a scan holds no more than one bucket's entries.
//!
//! * A scan of buckets (`scan`) is exact. It stops the shape changing
//!   while it lives, so each entry held throughout is in one bucket it
//!   reads, once. It waits for a change of shape under way to end. A split
//!   or merge due meanwhile is not made, as when another is under way, and
//!   the chains grow longer meanwhile. Writers go on, as a bucket is read
//!   under its stripe's lock, released before the next is read.
//! * Removals made on many threads at once hold the shape as a scan of
//!   buckets does (`hold_shape`), so they change only their buckets' pages
//!   and merge none as the threads happen to meet. Buckets are merged back
//!   after, on one thread (RULES.md D1497).
//! * A scan of keys (`keys`) is for statistics. The shape may change
//!   meanwhile, so a split may move an entry past the scan, or before it.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{Entry, HashTable};
use crate::error::Result;
use crate::sync::lock_builtin;

/// A scan under way. The shape is not changed until it is dropped.
pub(super) struct Scanning(pub(super) Arc<HashTable>);

impl Drop for Scanning {
    fn drop(&mut self) {
        self.0.scans.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A read of a key under way, as `Scanning` is of every bucket, of a
/// table borrowed.
pub(super) struct Holding<'t>(&'t HashTable);

impl Drop for Holding<'_> {
    fn drop(&mut self) {
        self.0.scans.fetch_sub(1, Ordering::SeqCst);
    }
}

impl HashTable {
    /// Its shape held, as `held` holds it, until what this gives is
    /// dropped.
    pub(super) fn holding(&self) -> Holding<'_> {
        self.scans.fetch_add(1, Ordering::SeqCst);
        // A change of shape begun before holds the directory to its end.
        drop(lock_builtin(&self.directory));
        Holding(self)
    }

    /// Whether a scan of every bucket is under way, so the shape must not
    /// change.
    pub(super) fn scanned(&self) -> bool {
        self.scans.load(Ordering::SeqCst) > 0
    }

    /// The entries of bucket `b`, in the order added, read under its
    /// stripe's lock, each key's tree's after (`hash/overflow.rs`). No
    /// tree is freed while the lock is held.
    fn bucket(&self, b: u64) -> Result<Vec<Entry>> {
        let _locked = self.lock(&[b]);
        self.expanded(self.chain(self.head(b)?)?.1.into_iter().map(|(_, e)| e).collect())
    }

    /// Its shape held, not changed until what this gives is dropped. It
    /// returns once a change of shape under way has ended.
    pub(super) fn held(self: Arc<Self>) -> Scanning {
        self.scans.fetch_add(1, Ordering::SeqCst);
        // A change of shape begun before holds the directory to its end.
        drop(lock_builtin(&self.directory));
        Scanning(self)
    }

    /// Holds its shape as a scan of every bucket does, until
    /// `reshape_held`. It returns once a change of shape under way has
    /// ended.
    pub fn hold_shape(&self) {
        self.scans.fetch_add(1, Ordering::SeqCst);
        drop(lock_builtin(&self.directory));
    }

    /// Lets its shape change again after `hold_shape`, and merges buckets
    /// back on this thread while the entries fill too few pages.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors, and SQLCODE -916 if a chain is malformed.
    pub fn reshape_held(&self) -> Result<()> {
        self.scans.fetch_sub(1, Ordering::SeqCst);
        self.shrink()
    }

    /// Every entry, a bucket at a time, each bucket's in the order added.
    /// The shape does not change until what it gives is dropped. Entries
    /// added or removed meanwhile may or may not be given.
    pub fn scan(self: Arc<Self>) -> impl Iterator<Item = Result<Vec<(Vec<u8>, Vec<u8>)>>> + Send {
        let scanning = self.held();
        let mut b = 0_u64;
        std::iter::from_fn(move || {
            let table = &scanning.0;
            if b >= table.current().buckets() {
                return None;
            }
            let read = table.bucket(b);
            b = b.saturating_add(1);
            Some(read)
        })
    }

    /// Every entry's key, bucket by bucket, each bucket read under its
    /// stripe's lock alone, so writers go on meanwhile. It is for
    /// statistics, as a bucket split during the scan may move an entry past
    /// it, or before.
    pub fn keys(&self) -> impl Iterator<Item = Result<Vec<u8>>> + '_ {
        let (mut b, mut pending) = (0_u64, Vec::new().into_iter());
        std::iter::from_fn(move || {
            loop {
                if let Some(key) = pending.next() {
                    return Some(Ok(key));
                }
                if b >= self.current().buckets() {
                    return None;
                }
                let read = self.bucket(b);
                b = b.saturating_add(1);
                match read {
                    Ok(entries) => pending = entries.into_iter().map(|(key, _)| key).collect::<Vec<_>>().into_iter(),
                    Err(e) => return Some(Err(e)),
                }
            }
        })
    }
}
