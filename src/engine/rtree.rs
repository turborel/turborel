//! \[DESIGN\] A paged R-link tree using R* subtree selection and splitting.
//! Readers follow split stamps (Kornacker and Banks, VLDB 1995), rather
//! than a B-link tree's ordered high key. Splits move entries only to a
//! new right sibling. Reinsertion and deletion condensation are excluded
//! because they move entries between already visited search branches.
//!
//! A full node is split before the insertion changes any entry. If page
//! allocation or parent posting fails, old entries remain reachable by
//! their right links, and the failed insertion has made no logical change.
//! A subsequent writer finishes the outstanding split. This matches the
//! index undo contract without adding physical log records, since the
//! database checkpoints the pager's shadow and replays its logical row log
//! (RULES.md D25).
//!
//! Bounds are enlarged from the root down before a leaf gains an entry.
//! A writer rechecks each node's split stamp under its node lock. A stale
//! path retries instead of adding a point outside a newly split parent's
//! bounds. Changes of one rectangle are serialized by its stripe lock, so
//! a changed subtree choice cannot create a second copy of an existing
//! entry, and the rows of a duplicated rectangle move to and from its
//! overflow tree one change at a time (`overflow.rs`, RULES.md D2752).
//!
//! An index built whole is packed by Sort-Tile-Recursive from the root
//! down (`pack.rs`). Nodes that deletes empty or leave under minimum fill
//! are taken out or merged into a new node, their pages freed once no
//! operation can still reach them (`reclaim.rs`, RULES.md D139). Freed pages are allocated again, so split
//! stamps come from a counter in the meta page, never from page numbers.

mod estimate;
mod join;
mod meta;
mod nearest;
mod node;
mod overflow;
mod pack;
mod reclaim;
mod scan;
mod shape;
mod stripe;
mod write;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::locks::Locks;
use crate::engine::tree::{BLinkTree, Entered, Epochs};
use crate::error::{Code, Result, SqlError};
use crate::memory::MemoryBudget;
use crate::spatial::Bounds;
use crate::storage::RowId;
use crate::sync::lock_builtin;

pub use join::{Join, Joined};
use meta::{Meta, meta_bytes};
pub use nearest::Nearest;
use node::{ENTRY_BYTES, HEADER, Node};
use overflow::Dropped;
pub use scan::Scan;
pub use shape::Level;
pub use stripe::{Stripe, centre_x};

/// \[DESIGN\] (RULES.md D460, D3893) The fewest and most rectangle-lock
/// stripes, independent of tree size. Writers of rectangles running at
/// once meet with the odds `sync::stripes_between` bounds, since a
/// rectangle's stripe is a hash of it. The sixty-four it had are the least,
/// and the most keeps a tree's stripes within 8 KiB, a word each.
const STRIPES: (usize, usize) = (64, 1024);
/// At least four entries allow a split into two nonempty legal groups.
const MIN_CAPACITY: usize = 4;
/// The stamp of a new tree's root; the counter gives the ones after it.
const FIRST_STAMP: u64 = 1;

/// A counted index of finite Cartesian rectangles and row identifiers.
/// Clones share the tree and its locks. Each tree locator must have one
/// live instance, with its clones used for concurrent operations.
#[derive(Clone)]
pub struct RTree {
    inner: Arc<Inner>,
    /// \[DESIGN\] (RULES.md D1573) The stripe its scans read, none for
    /// every entry (`stripe.rs`).
    stripe: Option<Stripe>,
}

struct Inner {
    pool: Arc<BufferPool>,
    file: FileId,
    meta: PageId,
    capacity: usize,
    locks: Locks,
    /// Writers of one rectangle, by the XXH3 of its coordinates' bits.
    stripes: Vec<Mutex<()>>,
    splits: AtomicU64,
    right_moves: AtomicU64,
    /// The operations under way by epoch, and the pages taken out of the
    /// tree to free once none can hold them (`reclaim.rs`).
    epochs: Epochs,
    /// Pages retired and not yet freed, so a remove looks for frees only
    /// when there are some.
    retired: AtomicU64,
    reclaimed: AtomicU64,
    narrowed: AtomicU64,
    /// The tree whose overflow tree this one shares, of a tree packed
    /// beside it (`pack.rs`); none of a tree of its own.
    owner: Option<RTree>,
    /// Its overflow tree once opened or made, never at open (D1497).
    overflow: Mutex<Option<Arc<BLinkTree>>>,
    /// The generations collapsed or moved, their rows dropped from the
    /// overflow tree once no operation may still read them.
    dropped: Mutex<Vec<Dropped>>,
    /// The generations in `dropped`, so a remove looks there only when
    /// there are some.
    dropping: AtomicU64,
}

/// An operation or scan counted in the tree's epoch until it is dropped,
/// so no page it may still read is freed (RULES.md D139).
pub(super) struct Pin {
    inner: Arc<Inner>,
    entered: Entered,
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.inner.epochs.leave(self.entered);
    }
}

/// The nodes a traversal has read, bounded by the pages its file holds,
/// so a corrupt cycle of links ends. The count of pages is read again only
/// when it is passed, so the tree may grow meanwhile.
#[derive(Default)]
struct Visits {
    visited: u64,
    limit: u64,
}

impl Visits {
    /// Counts one node read of `tree`.
    ///
    /// # Errors
    ///
    /// The buffer pool's. SQLCODE -916, saying `why`, once more nodes are
    /// read than the file holds.
    fn count(&mut self, tree: &RTree, why: &str) -> Result<()> {
        self.visited = self.visited.saturating_add(1);
        if self.visited > self.limit {
            self.limit = tree.inner.pool.pages_in_use(tree.inner.file)?;
            if self.visited > self.limit {
                return Err(corrupt(why));
            }
        }
        Ok(())
    }
}

/// A remembered child and its split stamp. Only nodes split since this
/// stamp was read belong to its right-link chain.
#[derive(Clone, Copy)]
struct Visit {
    id: PageId,
    stamp: u64,
    level: u8,
}

impl RTree {
    /// Creates an empty tree in a registered pager file.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors; SQLCODE -910 if pages are too small.
    pub fn create(pool: Arc<BufferPool>, file: FileId) -> Result<RTree> {
        Self::create_from((pool, file), FIRST_STAMP, None)
    }

    /// A new tree whose stamps start at `first`, sharing `owner`'s
    /// overflow tree if one is given.
    fn create_from((pool, file): (Arc<BufferPool>, FileId), first: u64, owner: Option<RTree>) -> Result<RTree> {
        let capacity = capacity(&pool, file)?;
        let root = {
            let (root, mut page) = pool.new_page(file)?;
            *page = Node::empty(first, 0).bytes()?;
            root
        };
        let meta = {
            let (meta, mut page) = match pool.new_page(file) {
                Ok(made) => made,
                Err(error) => {
                    // An unpublished root has no readers. Failed cleanup
                    // leaks a page only; preserve the allocation error.
                    let _ = pool.free(file, root);
                    return Err(error);
                }
            };
            *page = meta_bytes(Meta { root, stamp: first, next: first.saturating_add(1), overflow: None });
            meta
        };
        Ok(Self::with((pool, file), meta, capacity, owner))
    }

    /// Opens a tree at its meta page. Stored pages use the same format on
    /// all platforms; other versions are refused, never guessed.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors; SQLCODE -916 for malformed metadata.
    pub fn open(pool: Arc<BufferPool>, file: FileId, meta: PageId) -> Result<RTree> {
        let capacity = capacity(&pool, file)?;
        let tree = Self::with((pool, file), meta, capacity, None);
        tree.root()?;
        Ok(tree)
    }

    fn with((pool, file): (Arc<BufferPool>, FileId), meta: PageId, capacity: usize, owner: Option<RTree>) -> RTree {
        RTree {
            inner: Arc::new(Inner {
                pool,
                file,
                meta,
                capacity,
                locks: Locks::new(),
                stripes: (0..crate::sync::stripes_between(STRIPES.0, STRIPES.1)).map(|_| Mutex::new(())).collect(),
                splits: AtomicU64::new(0),
                right_moves: AtomicU64::new(0),
                epochs: Epochs::new(),
                retired: AtomicU64::new(0),
                reclaimed: AtomicU64::new(0),
                narrowed: AtomicU64::new(0),
                owner,
                overflow: Mutex::new(None),
                dropped: Mutex::new(Vec::new()),
                dropping: AtomicU64::new(0),
            }),
            stripe: None,
        }
    }

    /// The page needed to reopen the tree after a checkpoint.
    pub fn meta(&self) -> PageId {
        self.inner.meta
    }

    /// The number of structural splits and followed right links since
    /// this instance opened. They are counters for observation, never
    /// search state.
    pub fn counts(&self) -> (u64, u64) {
        (self.inner.splits.load(Ordering::Relaxed), self.inner.right_moves.load(Ordering::Relaxed))
    }

    /// The nodes taken out or merged, and the ancestor entries narrowed,
    /// since this instance opened. They are counters for observation, never
    /// search state.
    pub fn reclaimed(&self) -> (u64, u64) {
        (self.inner.reclaimed.load(Ordering::Relaxed), self.inner.narrowed.load(Ordering::Relaxed))
    }

    /// Counts an operation in the tree's epoch while the pin lives.
    pub(super) fn pin(&self) -> Pin {
        Pin { inner: Arc::clone(&self.inner), entered: self.inner.epochs.enter() }
    }

    /// Adds one reference to `(bounds, row)`, returned once by a scan.
    ///
    /// # Errors
    ///
    /// Storage errors; SQLCODE -910 if its reference count would overflow.
    /// A failed call adds no reference. Structural splits may remain.
    pub fn insert(&self, bounds: Bounds, row: RowId) -> Result<()> {
        let _writers = self.writers(bounds)?;
        let _pin = self.pin();
        self.insert_counted(bounds, row, 1)
    }

    /// The lock of writers of `bounds`, by the XXH3 of its coordinates'
    /// bits (RULES.md D460).
    fn writers(&self, bounds: Bounds) -> Result<std::sync::MutexGuard<'_, ()>> {
        let ([min_x, min_y], [max_x, max_y]) = (bounds.lower().map(f64::to_bits), bounds.upper().map(f64::to_bits));
        let hash = crate::hash::xxhash::xxh3_64_words(&[min_x, min_y, max_x, max_y], 0);
        let count = u64::try_from(self.inner.stripes.len()).unwrap_or(1);
        let stripe = usize::try_from(hash.checked_rem(count).unwrap_or_default()).unwrap_or_default();
        let lock = self.inner.stripes.get(stripe).ok_or_else(|| corrupt("a rectangle-lock stripe is missing"))?;
        Ok(lock_builtin(lock))
    }

    /// Removes one reference to `(bounds, row)`. An absent entry is a
    /// no-op. A leaf left empty or under minimum fill is taken out or
    /// merged with a sibling, its page freed once no scan can reach it.
    ///
    /// # Errors
    ///
    /// Storage errors. A failed call removes no reference.
    pub fn remove(&self, bounds: Bounds, row: RowId) -> Result<()> {
        let writers = self.writers(bounds)?;
        let pin = self.pin();
        if let Some(leaf) = self.remove_counted(bounds, row)? {
            // Reclamation only gives space back. The reference is already
            // removed, so its failure leaves a sparse leaf, never a wrong one.
            let _ = self.reclaim(leaf, bounds);
        }
        drop(pin);
        drop(writers);
        // Freeing retired pages only gives space back, and a page it fails
        // to free stays allocated.
        let _ = self.release();
        Ok(())
    }

    /// Visits every entry intersecting `bounds`, or every entry if none.
    /// Entries held for the whole scan appear once even through splits;
    /// entries concurrently added or removed may or may not appear.
    pub fn scan(&self, bounds: Option<Bounds>) -> Scan {
        Scan::new(self.clone(), bounds)
    }

    /// Visits rectangles in increasing Euclidean distance from `query`,
    /// then row-id order. Taking the first k entries stops the traversal
    /// as soon as they are known. The frontier draws on `budget`.
    ///
    /// # Errors
    ///
    /// Storage errors; SQLCODE -918 if the frontier exceeds the budget.
    /// An error after construction is yielded once by the iterator.
    pub fn nearest(&self, query: Bounds, budget: &Arc<MemoryBudget>) -> Result<Nearest> {
        let _pin = self.pin();
        Nearest::new(self.clone(), query, budget)
    }

    /// Candidates ordered by monotone envelope lower bounds. Decline if
    /// the query or root envelope exceeds the caller's finite-distance
    /// domain; the captured root includes unfinished split siblings.
    pub(crate) fn nearest_candidates(&self, query: Bounds, domain: Bounds, budget: &Arc<MemoryBudget>) -> Result<Option<Nearest>> {
        let _pin = self.pin();
        Nearest::candidates(self.clone(), query, domain, budget)
    }

    /// Candidates farthest first, each with its distance's negated upper
    /// bound, nondecreasing, under the certificate `nearest_candidates`
    /// takes (RULES.md D135).
    pub(crate) fn farthest_candidates(&self, query: Bounds, domain: Bounds, budget: &Arc<MemoryBudget>) -> Result<Option<Nearest>> {
        let _pin = self.pin();
        Nearest::farthest(self.clone(), query, domain, budget)
    }

    /// Whether `query` and every entry lie within `domain`, as the
    /// captured root's envelope and its unfinished split siblings show.
    /// This is the certificate `nearest_candidates` takes, for a distance
    /// window.
    /// Ancestors are enlarged before an entry is inserted, so it covers
    /// every entry committed before the call.
    ///
    /// # Errors
    ///
    /// Storage errors or malformed links.
    pub(crate) fn within_domain(&self, query: Bounds, domain: Bounds) -> Result<bool> {
        if !domain.contains(query) {
            return Ok(false);
        }
        let _pin = self.pin();
        let envelope = nearest::root_envelope(self, self.root()?)?;
        Ok(envelope.is_none_or(|bounds| domain.contains(bounds)))
    }

    /// Streams intersecting pairs, pruning disjoint branches of both
    /// trees. Self-joins include both directions and each self-pair.
    /// Stable pairs appear once; concurrent changes are optional.
    ///
    /// # Errors
    ///
    /// Storage errors; SQLCODE -918 if the frontier exceeds the budget.
    /// An error after construction is yielded once by the iterator.
    pub fn join(&self, other: &RTree, budget: &Arc<MemoryBudget>) -> Result<Join> {
        let _pin = self.pin();
        Join::new(self.clone(), other.clone(), budget)
    }

    /// Frees the nodes and meta page of a discarded tree. The caller must
    /// ensure no operation, including a cursor, will access it again.
    ///
    /// # Errors
    ///
    /// Storage errors or malformed links. Some pages may already be freed.
    pub fn free(&self) -> Result<()> {
        let mut pages = Vec::new();
        let mut walk = scan::Walk::new(self.clone(), None);
        while let Some((id, _)) = walk.node()? {
            pages.push(id);
        }
        drop(walk);
        self.free_overflow()?;
        pages.extend(self.inner.epochs.all_retired());
        pages.push(self.inner.meta);
        pages.into_iter().try_for_each(|id| self.inner.pool.free(self.inner.file, id))
    }

    fn root(&self) -> Result<Visit> {
        let meta = self.meta_fields()?;
        // The root's level is in its header; its entries are read by
        // whoever visits it.
        let level = Node::level_of(&self.inner.pool.read(self.inner.file, meta.root.0)?)?;
        Ok(Visit { id: meta.root, stamp: meta.stamp, level })
    }

    fn read(&self, id: PageId) -> Result<Node> {
        let mut node = Node::empty(0, 0);
        self.read_into(id, &mut node)?;
        Ok(node)
    }

    /// Reads node `id` into `node`, reusing its entries' allocation.
    fn read_into(&self, id: PageId, node: &mut Node) -> Result<()> {
        let page = self.inner.pool.read(self.inner.file, id.0)?;
        node.parse_into(&page)?;
        if node.right == Some(id) || node.entries.len() > self.inner.capacity {
            return Err(corrupt("a node links to itself or exceeds its capacity"));
        }
        Ok(())
    }

    fn store(&self, id: PageId, node: &Node) -> Result<()> {
        let bytes = node.bytes()?;
        *self.inner.pool.write(self.inner.file, id)? = bytes;
        Ok(())
    }
}

fn capacity(pool: &BufferPool, file: FileId) -> Result<usize> {
    let capacity = pool.capacity(file)?.saturating_sub(HEADER).checked_div(ENTRY_BYTES).unwrap_or_default();
    if capacity < MIN_CAPACITY {
        return Err(SqlError::new(Code::Api, "[DESIGN] R-tree pages must hold at least four entries"));
    }
    Ok(capacity)
}

/// The pages taken out and not yet freed are freed as the last clone
/// goes, since no operation can hold them then, and so are the overflow
/// rows of the generations left to drop. A failure leaves them to
/// the file, which costs space only.
impl Drop for Inner {
    fn drop(&mut self) {
        let overflow = lock_builtin(&self.overflow).take();
        overflow::drop_all(overflow.as_ref(), &mut lock_builtin(&self.dropped));
        for page in self.epochs.all_retired() {
            let _ = self.pool.free(self.file, page);
        }
    }
}

#[cold]
#[inline(never)]
fn corrupt(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] an R-tree is malformed: {why}"))
}

#[cfg(test)]
mod tests;
