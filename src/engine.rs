//! \[DESIGN\] The built-in storage engines and the paged structures of the
//! built-in index methods, over the storage foundation (RULES.md D30). There
//! are two engines (D31). The row store keeps a table as records. The column
//! store freezes rows written to the row store into groups of each column's
//! values. The modules are built bottom up.
//!
//! * `record` holds a row's bytes by its columns' types. Any column is found
//!   without decoding the rest.
//! * `key` makes index keys as bytes that sort as SQL compares their values.
//! * `locks` holds the node locks of the paged R-link tree and DiskANN graph.
//! * `tree` is a B-link tree over the buffer pool, keyed by bytes. Tables use
//!   it by row id, and indexes by key, then row id.
//! * `hash` is a hash table over the buffer pool, by linear hashing. The hash
//!   index method and operators that spill use it.
//! * `rows` is the row-store layout. A table is a tree of records keyed by
//!   row id, with long values out of line.
//! * `columns` holds the column layout's frozen row groups. Each column's
//!   values are in chunks of their own, under a table of the row store.
//! * `rtree` is a paged R-link tree for the spatial index method.
//! * `diskann`, `hnsw`, `ivf` and `sparse` are the paged structures of the
//!   vector index methods.
//! * `spread` runs the pieces of a structure's load on the threads a
//!   parallel fill gives it.

pub mod columns;
pub mod diskann;
pub mod hash;
pub mod hnsw;
pub mod ivf;
pub mod key;
pub mod linked;
mod locks;
pub mod record;
pub mod rows;
pub mod rtree;
pub mod sparse;
pub mod spread;
pub mod tree;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::disk::buffer::{AheadReader, BufferPool, FileId, READ_AHEAD_PAGES};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::{DEFAULT_PAGE_SIZE, Pager};
use crate::error::SqlError;
use crate::hash::HashFunction;
use crate::memory::MemoryBudget;
use crate::sync::lock_builtin;
use crate::value::DataType;

/// \[DESIGN\] The bytes of the buffer pool of a pager file in memory, 2
/// MiB. Its pages are in memory anyway, so the pool only spares their
/// encoding and checksum.
pub const MEMORY_POOL_BYTES: usize = 2 << 20;

/// A pager file in a file system of its own in memory, in a buffer pool of
/// `MEMORY_POOL_BYTES` of its own. Both draw on `budget` and are held by
/// `what`. Tests put pages kept nowhere else in it.
///
/// # Errors
///
/// SQLCODE -918 if the budget cannot grant the pool; the pager's errors.
#[cfg(test)]
pub(crate) fn memory_file(budget: &Arc<MemoryBudget>, what: &str) -> Result<(Arc<BufferPool>, FileId), SqlError> {
    memory_file_of(budget, (MEMORY_POOL_BYTES, Arc::new(crate::hash::xxhash::Xxh3Hash)), what)
}

/// As `memory_file`, its pool of `bytes`, its pages checksummed by `hash`.
fn memory_file_of(
    budget: &Arc<MemoryBudget>,
    (bytes, hash): (usize, Arc<dyn HashFunction>),
    what: &str,
) -> Result<(Arc<BufferPool>, FileId), SqlError> {
    let fs = MemoryFileSystem::within(Arc::clone(budget), &format!("the pages of {what}"));
    let pager = Pager::create(&fs, Path::new("/pages"), hash, Pipeline::none(), DEFAULT_PAGE_SIZE)?;
    let pool = Arc::new(BufferPool::in_budget(budget, (bytes, pager.page_size()), what)?.standing());
    let file = pool.add_pager(Arc::new(pager));
    Ok((pool, file))
}

/// \[DESIGN\] Pages in memory, made when first asked for: a pager file in a
/// file system of its own, in a buffer pool of the bytes it is sized to
/// then, reserved of the budget it is given. A database kept in memory
/// gives one to its built-in engine and index methods, which share it, as
/// a database kept in a directory shares its data file, sized by its
/// setting STORAGE.POOL_BYTES, its read-ahead by STORAGE.READ_AHEAD_PAGES,
/// done by the database's read-ahead job (`AheadReader`).
pub(crate) struct MemoryPages {
    budget: Mutex<Arc<MemoryBudget>>,
    bytes: AtomicUsize,
    /// The pages its pool reads ahead at once (`BufferPool::read_ahead`).
    read_ahead: AtomicUsize,
    /// What reads ahead for their pool, if a database's.
    reader: Mutex<Option<Arc<AheadReader>>>,
    /// What their pages are checksummed by, XXH3-64 on the database's
    /// kernels once it registers a set (RULES.md D3840).
    checksum: Mutex<Arc<dyn HashFunction>>,
    made: Mutex<Option<(Arc<BufferPool>, FileId, usize)>>,
}

impl MemoryPages {
    /// Pages whose pool will be of `bytes`, reserved of a budget of their
    /// own, limited by nothing else, until they are given another.
    pub(crate) fn new(bytes: usize) -> Arc<MemoryPages> {
        Arc::new(MemoryPages {
            budget: Mutex::new(MemoryBudget::new(usize::MAX)),
            bytes: AtomicUsize::new(bytes),
            read_ahead: AtomicUsize::new(READ_AHEAD_PAGES),
            reader: Mutex::new(None),
            checksum: Mutex::new(Arc::new(crate::hash::xxhash::Xxh3Hash)),
            made: Mutex::new(None),
        })
    }

    /// Makes `budget` the one their pool draws on, if made after.
    pub(crate) fn use_budget(&self, budget: Arc<MemoryBudget>) {
        *lock_builtin(&self.budget) = budget;
    }

    /// Checksums their pages by `hash` if their file is made after, as
    /// XXH3-64 gives them on a database's kernels (RULES.md D3840).
    pub(crate) fn use_checksum(&self, hash: Arc<dyn HashFunction>) {
        *lock_builtin(&self.checksum) = hash;
    }

    /// The budget their pool draws on. The index methods that share these
    /// pages reserve their work buffers of it too.
    pub(crate) fn budget(&self) -> Arc<MemoryBudget> {
        Arc::clone(&lock_builtin(&self.budget))
    }

    /// Makes their pool of `bytes`, made or when it is, the pool made
    /// grown or shrunk in place (RULES.md D2521).
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant a growth of the pool made,
    /// which leaves it as it was.
    pub(crate) fn resize(&self, bytes: usize) -> Result<(), SqlError> {
        let mut made = lock_builtin(&self.made);
        if let Some((pool, _, size)) = made.as_mut().filter(|m| m.2 != bytes) {
            pool.resize(bytes)?;
            *size = bytes;
        }
        self.bytes.store(bytes, Ordering::Release);
        Ok(())
    }

    /// Has their pool read `pages` ahead at once, made or when it is.
    pub(crate) fn set_read_ahead(&self, pages: usize) {
        let made = lock_builtin(&self.made);
        self.read_ahead.store(pages, Ordering::Release);
        if let Some((pool, _, _)) = made.as_ref() {
            pool.set_read_ahead(pages);
        }
    }

    /// Has `reader` read ahead for their pool, made or when it is.
    pub(crate) fn use_reader(&self, reader: Arc<AheadReader>) {
        let made = lock_builtin(&self.made);
        if let Some((pool, _, _)) = made.as_ref() {
            reader.serve(pool);
        }
        *lock_builtin(&self.reader) = Some(reader);
    }

    /// Their pool and file, made if not yet, held by `what`.
    ///
    /// # Errors
    ///
    /// As `memory_file`.
    pub(crate) fn file(&self, what: &str) -> Result<(Arc<BufferPool>, FileId), SqlError> {
        let mut made = lock_builtin(&self.made);
        if let Some((pool, file, _)) = made.as_ref() {
            return Ok((Arc::clone(pool), *file));
        }
        let budget = Arc::clone(&lock_builtin(&self.budget));
        let bytes = self.bytes.load(Ordering::Acquire);
        let hash = Arc::clone(&lock_builtin(&self.checksum));
        let (pool, file) = memory_file_of(&budget, (bytes, hash), what)?;
        pool.set_read_ahead(self.read_ahead.load(Ordering::Acquire));
        if let Some(reader) = lock_builtin(&self.reader).as_ref() {
            reader.serve(&pool);
        }
        *made = Some((Arc::clone(&pool), file, bytes));
        Ok((pool, file))
    }

    /// Whether their pool, if made, still lets frames past its bound go
    /// (`BufferPool::settling`).
    pub(crate) fn settling(&self) -> bool {
        lock_builtin(&self.made).as_ref().is_some_and(|(pool, _, _)| pool.settling())
    }

    /// The bytes their pool was made of, if it was made.
    pub(crate) fn made_bytes(&self) -> Option<usize> {
        lock_builtin(&self.made).as_ref().map(|(_, _, bytes)| *bytes)
    }
}

/// The width of a column's value in a record's fixed part, if it has one,
/// as its kind says. Character strings have none, as they vary in length.
pub(crate) fn fixed_width(data_type: &DataType) -> Option<usize> {
    data_type.kind().record_width(data_type)
}
