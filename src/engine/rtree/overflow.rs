//! \[DESIGN\] The overflow tree of an R-link tree's duplicated rectangles
//! (RULES.md D2752). Identical rectangles of many rows would fill leaf
//! after leaf, and a search for one row of the rectangle would read every
//! one of them. So once a rectangle's entries outgrow the least a leaf
//! holds, those of one leaf move to a B-link tree in the same pager file,
//! keyed by the rectangle's bits, a generation and the row, each valued by
//! its count. One leaf entry then stands for them. It keeps the rectangle,
//! its id is the generation and its count, its high bit set, says how many
//! rows it stands for (`node.rs`). A search that meets it reads the rows
//! of its generation as one more source of entries of the rectangle, and
//! a look up of one row is one exact descent and one seek.
//!
//! The tree's meta page names the overflow tree, made with the first
//! rectangle that overflows and opened as one is first met, so an open
//! reads none of it (D1497). Generations come from a counter kept in the
//! overflow tree itself, under a key no row's has, so a tree packed beside
//! another (`pack.rs`), which shares its overflow tree, never repeats one.
//!
//! The rows of a generation are made before the leaf entry that names
//! them, and the leaf's one write that adds it takes out the ordinary
//! entries they came from. A scan reads the leaf before or after, and
//! sees each row once. The reverse, a collapse back into ordinary entries,
//! cannot drop the rows at once, as a scan that read the leaf entry before
//! may read them after. So they are dropped once every operation that
//! began before has ended, as the B-link tree frees a page it took out.
//! Rows left by a crash before their drop are of a generation no entry
//! names and none is given again, which costs space only.

#[cfg(any(test, feature = "test-hooks"))]
mod check;
mod write;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::node::Entry;
use super::scan::Walk;
use super::{Meta, RTree, corrupt, meta_bytes};
use crate::engine::tree::{BLinkTree, Update, Visit};
use crate::error::Result;
use crate::spatial::Bounds;
use crate::storage::RowId;
use crate::sync::lock_builtin;

/// The bytes of a key's rectangle and generation, before its row.
const PREFIX: usize = 40;
/// The bytes of a row's key, its rectangle, generation and row.
const KEY: usize = 48;
/// The bytes of a count or a row, a big-endian u64.
const WORD: usize = 8;
/// The key of the generation counter, one byte, so no row's key of
/// `KEY` bytes is it.
const GENERATIONS: [u8; 1] = [0];
/// The first generation given.
const FIRST_GENERATION: u64 = 1;

/// A generation whose rows are dropped once no operation that began by
/// `epoch` is left.
#[derive(Clone, Copy)]
pub(super) struct Dropped {
    epoch: u64,
    bounds: Bounds,
    generation: u64,
}

/// The key bytes of `bounds` and `generation`, which each row's key of
/// them begins with.
pub(super) fn prefix(bounds: Bounds, generation: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(KEY);
    for word in bounds.lower().into_iter().chain(bounds.upper()).map(f64::to_bits).chain([generation]) {
        bytes.extend_from_slice(&word.to_be_bytes());
    }
    bytes
}

/// The key of `row` in `generation` of `bounds`.
pub(super) fn key(bounds: Bounds, generation: u64, row: RowId) -> Vec<u8> {
    let mut bytes = prefix(bounds, generation);
    bytes.extend_from_slice(&row.to_be_bytes());
    bytes
}

/// The u64 a big-endian word holds.
fn word(bytes: &[u8]) -> Result<u64> {
    <[u8; WORD]>::try_from(bytes).map(u64::from_be_bytes).map_err(|_| corrupt("an overflow entry is malformed"))
}

/// The row a key of `KEY` bytes ends with.
fn row_of(key: &[u8]) -> Result<RowId> {
    if key.len() != KEY {
        return Err(corrupt("an overflow key is malformed"));
    }
    word(key.get(PREFIX..).unwrap_or_default())
}

/// \[DESIGN\] (RULES.md D2890) The rows of one generation, each with its
/// count, in row order. They are read in turns of at most `most` rows, each
/// a probe from the row after the last (`BLinkTree::first_from`, D859) that
/// shows each entry where it lies. So a row costs no copy of its key or
/// value and no allocation, and the rows held are as many as one leaf of
/// the R-tree holds, however many share the rectangle.
pub(super) struct Rows {
    overflow: Arc<BLinkTree>,
    bounds: Bounds,
    generation: u64,
    /// The rows of the last turn, and the place of the next to give.
    held: Vec<(RowId, u64)>,
    at: usize,
    /// The row the next turn begins at, none once the generation is read.
    from: Option<RowId>,
    /// The most rows a turn holds.
    most: usize,
}

impl Rows {
    /// Reads the next turn's rows into `held`, none once the generation
    /// is read.
    fn read(&mut self) -> Result<()> {
        self.held.clear();
        self.at = 0;
        let Some(from) = self.from.take() else { return Ok(()) };
        let wanted = prefix(self.bounds, self.generation);
        let (held, most) = (&mut self.held, self.most);
        let mut cut = false;
        self.overflow.first_from(&key(self.bounds, self.generation, from), |found, value| {
            if !found.starts_with(&wanted) {
                return Ok(Visit::Stop);
            }
            held.push((row_of(found)?, word(value)?));
            cut = held.len() >= most;
            Ok(if cut { Visit::Stop } else { Visit::Taken })
        })?;
        // A turn cut short goes on from the row after its last.
        if cut {
            self.from = held.last().and_then(|(row, _)| row.checked_add(1));
        }
        Ok(())
    }
}

impl Iterator for Rows {
    type Item = Result<(RowId, u64)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.at >= self.held.len()
            && let Err(error) = self.read()
        {
            self.from = None;
            return Some(Err(error));
        }
        let found = *self.held.get(self.at)?;
        self.at = self.at.saturating_add(1);
        Some(Ok(found))
    }
}

/// The rows of `generation` of `bounds` in `overflow`, in row order, read
/// `most` at a time.
fn rows_in(overflow: Arc<BLinkTree>, bounds: Bounds, generation: u64, most: usize) -> Rows {
    let most = most.max(1);
    Rows { overflow, bounds, generation, held: Vec::new(), at: 0, from: Some(0), most }
}

/// A generation no rows of `overflow` have had, from its counter.
pub(super) fn generation(overflow: &BLinkTree) -> Result<u64> {
    let mut given = FIRST_GENERATION;
    overflow.update(&GENERATIONS, |old| {
        given = old.map_or(Ok(FIRST_GENERATION), word)?;
        let next = given.checked_add(1).ok_or_else(|| corrupt("its overflow generations are exhausted"))?;
        Ok(Update::Put(next.to_be_bytes().to_vec()))
    })?;
    Ok(given)
}

/// Drops the rows of `generation` of `bounds` from `overflow`.
fn drop_in(overflow: &Arc<BLinkTree>, bounds: Bounds, generation: u64) -> Result<()> {
    let read = rows_in(Arc::clone(overflow), bounds, generation, usize::MAX);
    let rows: Vec<RowId> = read.map(|row| row.map(|(row, _)| row)).collect::<Result<_>>()?;
    rows.into_iter().try_for_each(|row| overflow.delete(&key(bounds, generation, row)).map(drop))
}

/// Drops the rows of every generation `dropped` holds, as the last clone
/// of a tree goes and no operation can read them. A failure leaves rows
/// no entry names, which costs space only.
pub(super) fn drop_all(overflow: Option<&Arc<BLinkTree>>, dropped: &mut Vec<Dropped>) {
    let Some(overflow) = overflow else { return };
    for d in dropped.drain(..) {
        let _ = drop_in(overflow, d.bounds, d.generation);
    }
}

impl RTree {
    /// The tree whose overflow tree this one uses, its owner's if it is
    /// packed beside it.
    fn keeper(&self) -> &RTree {
        self.inner.owner.as_ref().unwrap_or(self)
    }

    /// Its overflow tree, opened as it is first asked for, if it has one.
    ///
    /// # Errors
    ///
    /// Storage errors.
    pub(super) fn overflow(&self) -> Result<Option<Arc<BLinkTree>>> {
        let keeper = self.keeper();
        let mut cell = lock_builtin(&keeper.inner.overflow);
        if let Some(tree) = cell.as_ref() {
            return Ok(Some(Arc::clone(tree)));
        }
        let Some(page) = keeper.meta_fields()?.overflow else { return Ok(None) };
        let tree = Arc::new(BLinkTree::open(Arc::clone(&keeper.inner.pool), keeper.inner.file, page)?);
        *cell = Some(Arc::clone(&tree));
        Ok(Some(tree))
    }

    /// Its overflow tree, which a leaf entry standing for rows says it has.
    ///
    /// # Errors
    ///
    /// Storage errors; SQLCODE -916 if it has none.
    pub(super) fn overflowed(&self) -> Result<Arc<BLinkTree>> {
        self.overflow()?.ok_or_else(|| corrupt("an entry stands for rows of an overflow tree it lacks"))
    }

    /// Its overflow tree, made and named in the meta page if it has none.
    pub(super) fn overflow_made(&self) -> Result<Arc<BLinkTree>> {
        if let Some(tree) = self.overflow()? {
            return Ok(tree);
        }
        let keeper = self.keeper();
        let mut cell = lock_builtin(&keeper.inner.overflow);
        if let Some(tree) = cell.as_ref() {
            return Ok(Arc::clone(tree));
        }
        let _meta = keeper.inner.locks.lock(keeper.inner.meta)?;
        let meta = keeper.meta_fields()?;
        let tree = Arc::new(BLinkTree::create(Arc::clone(&keeper.inner.pool), keeper.inner.file)?);
        let named = keeper.inner.pool.write(keeper.inner.file, keeper.inner.meta);
        match named {
            Ok(mut page) => *page = meta_bytes(Meta { overflow: Some(tree.meta()), ..meta }),
            Err(error) => {
                // Nothing names the new tree, so failing to free it leaks
                // pages only. The write's own error is the one kept.
                let _ = tree.free();
                return Err(error);
            }
        }
        *cell = Some(Arc::clone(&tree));
        Ok(tree)
    }

    /// The rows `marker` stands for, in row order.
    ///
    /// # Errors
    ///
    /// Storage errors; SQLCODE -916 if the tree has no overflow tree.
    pub(super) fn overflow_rows(&self, marker: &Entry) -> Result<Rows> {
        Ok(rows_in(self.overflowed()?, marker.bounds, marker.id, self.inner.capacity))
    }

    /// The first row at or after `from` that `marker` stands for.
    ///
    /// # Errors
    ///
    /// As `overflow_rows`.
    pub(super) fn overflow_from(&self, marker: &Entry, from: RowId) -> Result<Option<RowId>> {
        let overflow = self.overflowed()?;
        let wanted = prefix(marker.bounds, marker.id);
        let mut found = None;
        overflow.first_from(&key(marker.bounds, marker.id, from), |key, _| {
            if key.starts_with(&wanted) {
                found = Some(row_of(key)?);
            }
            Ok(Visit::Stop)
        })?;
        Ok(found)
    }

    /// Drops the rows of `generation` of `bounds` once no operation that
    /// may have read an entry naming them is left.
    pub(super) fn drop_later(&self, bounds: Bounds, generation: u64) {
        let keeper = self.keeper();
        let epoch = keeper.inner.epochs.current();
        lock_builtin(&keeper.inner.dropped).push(Dropped { epoch, bounds, generation });
        keeper.inner.dropping.fetch_add(1, Ordering::Relaxed);
    }

    /// Drops the rows of `generation` of `bounds` now, as no entry names
    /// them.
    ///
    /// # Errors
    ///
    /// Storage errors. Rows not dropped cost space only.
    pub(super) fn drop_rows(&self, bounds: Bounds, generation: u64) -> Result<()> {
        self.overflow()?.map_or(Ok(()), |overflow| drop_in(&overflow, bounds, generation))
    }

    /// Drops the rows of each generation no operation may still read.
    ///
    /// # Errors
    ///
    /// Storage errors. Those not dropped are kept to drop next time.
    pub(super) fn release_dropped(&self) -> Result<()> {
        if self.inner.dropping.load(Ordering::Relaxed) == 0 {
            return Ok(());
        }
        let ready: Vec<Dropped> = {
            let mut dropped = lock_builtin(&self.inner.dropped);
            let (ready, kept) = dropped.drain(..).partition(|d| self.inner.epochs.passed(d.epoch));
            *dropped = kept;
            ready
        };
        self.inner.dropping.fetch_sub(u64::try_from(ready.len()).unwrap_or_default(), Ordering::Relaxed);
        for (at, d) in ready.iter().enumerate() {
            if let Err(error) = self.drop_rows(d.bounds, d.generation) {
                let mut dropped = lock_builtin(&self.inner.dropped);
                let left = ready.get(at..).unwrap_or_default();
                self.inner.dropping.fetch_add(u64::try_from(left.len()).unwrap_or_default(), Ordering::Relaxed);
                dropped.extend(left.iter().copied());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Frees its overflow tree with the tree, or of a tree packed beside
    /// another, drops the rows its leaf entries name.
    ///
    /// # Errors
    ///
    /// Storage errors or malformed links.
    pub(super) fn free_overflow(&self) -> Result<()> {
        if self.inner.owner.is_none() {
            lock_builtin(&self.inner.dropped).clear();
            return self.overflow()?.map_or(Ok(()), |tree| tree.free());
        }
        let mut walk = Walk::new(self.clone(), None);
        while let Some((_, node)) = walk.leaf()? {
            for e in node.entries.iter().filter(|e| e.overflowed()) {
                self.drop_rows(e.bounds, e.id)?;
            }
        }
        Ok(())
    }

    /// The most ordinary entries one rectangle keeps before those of a
    /// leaf move to the overflow tree, the least a leaf holds, so a look up
    /// compares no more of them than one sparse leaf has.
    pub(super) fn overflow_threshold(&self) -> usize {
        self.minimum_fill().max(1)
    }
}
