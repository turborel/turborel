//! \[DESIGN\] (RULES.md D2751) A key's entries past a page, kept in a
//! B-link tree of their own in the table's file (`engine/tree.rs`). It is
//! for a table of rows, a hash index's, whose values are row ids
//! (`HashTable::of_rows`). A key that many rows share would fill a chain
//! of pages, and finding one of its rows, or removing it, would read the
//! whole chain. So once a key's entries in its bucket take more than a
//! page, they move to a tree keyed by value, and an entry of the key that
//! names the tree's meta page, its marker, stays in the bucket. Finding a
//! row of the key is then the bucket's look up and one seek of the tree,
//! and so is removing it, however many rows share the key.
//!
//! * A tree's entry is a value and the times it was added, as a pair added
//!   twice is two entries.
//! * An insert appends to the bucket as any does, whether the key has a
//!   tree or not. When the append adds a page to the chain, each key whose
//!   entries in the chain take more than a page's room moves them to its
//!   tree, made if it has none. No more than a page is appended between
//!   two pages added, so a key's entries in its chain take at most two.
//! * A remove looks in the chain, then in the tree. When a remove leaves a
//!   key that has a tree fewer entries than half a page's room holds, the
//!   tree's entries move back to the chain, after the others, and the tree
//!   is freed. A key moves to a tree past a page and back below half of
//!   one, so a key on either edge moves again only after half a page of
//!   inserts or removes, never back and forth with each.
//! * Both moves rewrite the bucket's chain, as a split does, with the
//!   version odd, under the directory's lock and the bucket's stripe's, and
//!   not while a scan or a read of a key's values holds the shape. A move
//!   not made then is made at the next page added, or the next remove.
//! * A reader that locks nothing reads no tree. On a marker it holds the
//!   shape, as `values` does, and reads the key again with its tree, which
//!   no move frees meanwhile.
//! * A marker is an entry of its bucket. Splits and merges move it as any,
//!   and its tree stays where it is. The count of entries counts a tree's,
//!   and the count of bytes the bucket's alone, the marker's among them, as
//!   only those fill buckets. A scan, `keys` and `free` read each tree a
//!   marker names. An open reads none.

use std::ops::Bound;
use std::sync::Arc;

use super::bucket::{self, Entry};
use super::rewrite::{HELD_PAGES, Rewriter};
use super::{HashTable, Hashed, corrupt, hash};
use crate::disk::pager::PageId;
use crate::engine::tree::{BLinkTree, Direction, Update};
use crate::error::Result;
use crate::hash::xxhash::Xxh3Map;
use crate::sync::lock_builtin;

/// Bytes of a value of a table of rows, a row id.
pub(super) const ROW: usize = 8;
/// Bytes of a marker's value, a tree's meta page number below 2^56. It is
/// shorter than a row's, which tells one from the other, and an entry of
/// it fits wherever one of its key's rows does.
const MARKER: usize = 7;
/// Bytes of the times a tree's entry was added, a u64.
const TIMES: usize = 8;

/// The marker of the tree whose meta page is `meta`, if its number fits.
fn marker(meta: PageId) -> Option<Vec<u8>> {
    let bytes = meta.0.to_le_bytes();
    let (low, high) = (bytes.get(..MARKER)?, bytes.get(MARKER..)?);
    high.iter().all(|&b| b == 0).then(|| low.to_vec())
}

/// The meta page a marker's value names, if it is one.
fn named(value: &[u8]) -> Option<PageId> {
    if value.len() != MARKER {
        return None;
    }
    let mut bytes = [0_u8; TIMES];
    bytes.get_mut(..MARKER)?.copy_from_slice(value);
    Some(PageId(u64::from_le_bytes(bytes)))
}

/// The times a tree's entry was added, its value.
pub(super) fn times(value: &[u8]) -> Result<u64> {
    <[u8; TIMES]>::try_from(value).map(u64::from_le_bytes).map_err(|_| corrupt("a key's tree holds a malformed count"))
}

/// Adds `value` once more to `tree`.
fn add_to(tree: &BLinkTree, value: &[u8]) -> Result<()> {
    tree.update(value, |old| Ok(Update::Put(old.map_or(Ok(0), times)?.saturating_add(1).to_le_bytes().to_vec())))
}

/// The bytes an entry of `key` and `value` takes, signed.
fn signed(key: &[u8], value: &[u8]) -> i64 {
    i64::try_from(bucket::size(key, value)).unwrap_or(i64::MAX)
}

/// The keys whose entries move to their trees, by key, and the markers of
/// the trees made for them.
type Moving = (Xxh3Map<Vec<u8>, Arc<BLinkTree>>, Vec<Entry>);

/// What a walk of a chain for a remove found of its key.
#[derive(Default)]
pub(super) struct Taken {
    /// Whether the entry was taken from the chain.
    pub(super) chain: bool,
    /// Whether that left its page empty.
    pub(super) emptied: bool,
    /// The entries of the key compared.
    pub(super) compared: usize,
    /// The key's entries left in the chain, its marker not among them.
    pub(super) kept: u64,
    /// The key's tree, if it has one.
    pub(super) tree: Option<PageId>,
}

impl HashTable {
    /// It, as a table of rows, each value `ROW` bytes, whose keys of many
    /// entries keep them in trees (RULES.md D2751). It is said as the table
    /// is made or opened, and is not kept in its pages.
    #[must_use]
    pub fn of_rows(mut self) -> HashTable {
        self.rows = true;
        self
    }

    /// The tree a value of an entry names, if it is a marker of a table of
    /// rows.
    pub(super) fn marked(&self, value: &[u8]) -> Option<PageId> {
        if self.rows { named(value) } else { None }
    }

    /// The tree whose meta page is `meta`, opened as it is first used.
    pub(super) fn tree(&self, meta: PageId) -> Result<Arc<BLinkTree>> {
        let mut trees = lock_builtin(&self.trees);
        if let Some(tree) = trees.get(&meta.0) {
            return Ok(Arc::clone(tree));
        }
        let tree = Arc::new(BLinkTree::open(Arc::clone(&self.pool), self.file, meta)?);
        trees.insert(meta.0, Arc::clone(&tree));
        Ok(tree)
    }

    /// The bytes a page's entries may take.
    fn room(&self) -> usize {
        self.capacity.saturating_sub(bucket::HEADER)
    }

    /// The fewest entries `key` keeps in a tree, those half a page's room
    /// holds.
    fn fewest(&self, key: &[u8]) -> u64 {
        let half = self.room().checked_div(2).unwrap_or(0);
        u64::try_from(half.checked_div(bucket::size(key, &[0_u8; ROW])).unwrap_or(0)).unwrap_or(u64::MAX)
    }

    /// Calls `each` with each value of tree `meta`, as many times as it
    /// was added.
    pub(super) fn each_in_tree(&self, meta: PageId, each: &mut impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        for found in self.tree(meta)?.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward) {
            let (value, added) = found?;
            for _ in 0..times(&added)? {
                each(&value)?;
            }
        }
        Ok(())
    }

    /// `entries`, of a chain, each marker's replaced by its tree's entries.
    pub(super) fn expanded(&self, entries: Vec<Entry>) -> Result<Vec<Entry>> {
        let mut out = Vec::with_capacity(entries.len());
        for (key, value) in entries {
            match self.marked(&value) {
                Some(meta) => self.each_in_tree(meta, &mut |v| {
                    out.push((key.clone(), v.to_vec()));
                    Ok(())
                })?,
                None => out.push((key, value)),
            }
        }
        Ok(out)
    }

    /// `values`, of a key, each marker's replaced by its tree's values.
    pub(super) fn expanded_values(&self, values: Vec<Vec<u8>>) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::with_capacity(values.len());
        for value in values {
            match self.marked(&value) {
                Some(meta) => self.each_in_tree(meta, &mut |v| {
                    out.push(v.to_vec());
                    Ok(())
                })?,
                None => out.push(value),
            }
        }
        Ok(out)
    }

    /// Takes the entry of `key` and `value`, of hash `h`, from the chain
    /// that begins at `head`, the first there, under its stripe's lock.
    /// The walk of a table of rows goes on to the end, for the key's marker
    /// and the entries it keeps.
    pub(super) fn take_out(&self, (key, value): (&[u8], &[u8]), h: u64, head: PageId) -> Result<Taken> {
        if !self.rows {
            return self.take_first((key, value), h, head);
        }
        let (f, mut taken) = (bucket::fragment(h), Taken::default());
        let mut at = Some(head);
        while let Some(p) = at.take() {
            let (values, compared) = {
                let page = self.pool.read(self.file, p.0)?;
                at = bucket::next(&page)?;
                bucket::find_counted(&page, key, f)?
            };
            taken.compared = taken.compared.saturating_add(compared);
            for v in &values {
                match self.marked(v) {
                    Some(meta) => taken.tree = Some(meta),
                    None => taken.kept = taken.kept.saturating_add(1),
                }
            }
            if !taken.chain && values.iter().any(|v| v == value) {
                let mut page = self.pool.write(self.file, p)?;
                taken.chain = bucket::remove(&mut page, (key, value), f)?.0;
                taken.emptied = bucket::is_empty(&page)?;
                taken.kept = taken.kept.saturating_sub(u64::from(taken.chain));
            }
        }
        Ok(taken)
    }

    /// `take_out` of a table not of rows. Such a table keeps no tree and
    /// counts no key's entries, so each page is held once, for writing,
    /// and the walk stops at the entry. Reading a page before holding it
    /// for writing would hold the page of the entry twice and compare its
    /// entries twice for each remove (RULES.md D2751).
    fn take_first(&self, (key, value): (&[u8], &[u8]), h: u64, head: PageId) -> Result<Taken> {
        let (f, mut taken) = (bucket::fragment(h), Taken::default());
        let mut at = Some(head);
        while let Some(p) = at.take() {
            let mut page = self.pool.write(self.file, p)?;
            let (removed, compared) = bucket::remove(&mut page, (key, value), f)?;
            taken.compared = taken.compared.saturating_add(compared);
            if removed {
                taken.chain = true;
                taken.emptied = bucket::is_empty(&page)?;
                break;
            }
            at = bucket::next(&page)?;
        }
        Ok(taken)
    }

    /// Takes `value` once from tree `meta`, and returns whether it was there.
    pub(super) fn take_from_tree(&self, meta: PageId, value: &[u8]) -> Result<bool> {
        let mut found = false;
        self.tree(meta)?.update(value, |old| {
            let Some(added) = old else { return Ok(Update::Keep) };
            found = true;
            Ok(match times(added)? {
                0 | 1 => Update::Remove,
                n => Update::Put(n.saturating_sub(1).to_le_bytes().to_vec()),
            })
        })?;
        Ok(found)
    }

    /// The keys of the chain whose pages are `pages`, `held` its entries if
    /// read, whose entries there take more than a page's room, each with
    /// its tree if it has one.
    fn heavy(&self, pages: &[PageId], held: Option<Hashed>) -> Result<Xxh3Map<Vec<u8>, Option<PageId>>> {
        let mut keys: Xxh3Map<Vec<u8>, (usize, Option<PageId>)> = Xxh3Map::default();
        self.each_entry((pages, held), &mut |_, (k, v)| {
            let size = bucket::size(&k, &v);
            let slot = keys.entry(k).or_default();
            match self.marked(&v) {
                Some(meta) => slot.1 = Some(meta),
                None => slot.0 = slot.0.saturating_add(size),
            }
            Ok(())
        })?;
        let room = self.room();
        Ok(keys.into_iter().filter(|(_, (bytes, _))| *bytes > room).map(|(k, (_, tree))| (k, tree)).collect())
    }

    /// Whether a key's entries in the chain that begins at `head` may take
    /// more than a page's room. Each page's widest fragment bounds what any
    /// key of it takes there (`bucket::widest`), so a chain whose bounds sum
    /// to a page's room or less holds no key `heavy` would find. An insert
    /// adds a page to a chain of keys of a row or a few each far oftener
    /// than a key outgrows a page, and this tells it so from the slots
    /// alone, with no entry copied and no key counted (RULES.md D2900). A
    /// chain past `HELD_PAGES` pages, or one that loops, is said to may, and
    /// read whole.
    fn may_outgrow(&self, head: PageId) -> Result<bool> {
        let (room, mut bound, mut at) = (self.room(), 0_usize, Some(head));
        for _ in 0..HELD_PAGES {
            let Some(p) = at else { return Ok(false) };
            let page = self.pool.read(self.file, p.0)?;
            bound = bound.saturating_add(bucket::widest(&page)?);
            if bound > room {
                return Ok(true);
            }
            at = bucket::next(&page)?;
        }
        Ok(at.is_some())
    }

    /// Moves to its tree the entries of each key of bucket `b` whose
    /// entries in its chain, which begins at `head`, take more than a
    /// page's room. It is called under the bucket's stripe's lock, as an
    /// insert adds a page to the chain. Returns the bytes the chain gained,
    /// negative as it lost them.
    pub(super) fn spill(&self, b: u64, head: PageId) -> Result<i64> {
        if !self.may_outgrow(head)? {
            return Ok(0);
        }
        let Ok(_directory) = self.directory.try_lock() else { return Ok(0) };
        if self.scanned() {
            return Ok(0);
        }
        let (pages, entries) = self.held_chain(head)?;
        let heavy = self.heavy(&pages, entries.clone())?;
        if heavy.is_empty() {
            return Ok(0);
        }
        self.forget_tails(&[b]);
        self.changing(|| self.move_out(&pages, entries, heavy))
    }

    /// The tree of each key of `heavy`, made for a key that has none, and
    /// the markers of those made.
    fn trees_of(&self, heavy: Xxh3Map<Vec<u8>, Option<PageId>>) -> Result<Moving> {
        let (mut trees, mut made) = (Xxh3Map::default(), Vec::new());
        for (key, had) in heavy {
            if let Some(meta) = had {
                trees.insert(key, self.tree(meta)?);
                continue;
            }
            let tree = BLinkTree::create(Arc::clone(&self.pool), self.file)?;
            // A page past a marker's reach leaves the key in its chain.
            let Some(value) = marker(tree.meta()) else {
                tree.free()?;
                continue;
            };
            let tree = Arc::new(tree);
            lock_builtin(&self.trees).insert(tree.meta().0, Arc::clone(&tree));
            made.push((key.clone(), value));
            trees.insert(key, tree);
        }
        Ok((trees, made))
    }

    /// Writes the chain whose pages are `pages`, `held` its entries if
    /// read, without the entries of the keys of `heavy`, which go to their
    /// trees, and with the markers of the trees made. Returns the bytes the
    /// chain gained.
    fn move_out(&self, pages: &[PageId], held: Option<Hashed>, heavy: Xxh3Map<Vec<u8>, Option<PageId>>) -> Result<i64> {
        let (trees, made) = self.trees_of(heavy)?;
        let mut kept = Rewriter::over(self, pages.to_vec());
        let mut gained = 0_i64;
        self.each_entry((pages, held), &mut |h, entry| {
            let tree = trees.get(&entry.0).filter(|_| self.marked(&entry.1).is_none());
            let Some(tree) = tree else { return kept.push(h, entry) };
            gained = gained.saturating_sub(signed(&entry.0, &entry.1));
            add_to(tree, &entry.1)
        })?;
        for (key, value) in made {
            gained = gained.saturating_add(signed(&key, &value));
            kept.push(hash(&key), (key, value))?;
        }
        kept.finish()?.iter().try_for_each(|p| self.pool.free(self.file, *p))?;
        Ok(gained)
    }

    /// Moves back to bucket `b`'s chain, which begins at `head`, the
    /// entries of `key`'s tree `meta`, and frees the tree, if the key has
    /// fewer entries than half a page's room holds, `kept` of them in the
    /// chain. It is called under the bucket's stripe's lock, as a remove
    /// leaves. It reads no more of the tree than those entries. Returns the
    /// bytes the chain gained.
    pub(super) fn collapse(&self, (b, head): (u64, PageId), key: &[u8], (meta, kept): (PageId, u64)) -> Result<i64> {
        let (fewest, tree) = (self.fewest(key), self.tree(meta)?);
        let (mut values, mut n) = (Vec::new(), kept);
        // The chain alone may hold enough, and the tree none.
        if n >= fewest {
            return Ok(0);
        }
        for found in tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward) {
            let (value, added) = found?;
            let added = times(&added)?;
            n = n.saturating_add(added);
            if n >= fewest {
                return Ok(0);
            }
            values.push((value, added));
        }
        let Ok(_directory) = self.directory.try_lock() else { return Ok(0) };
        if self.scanned() {
            return Ok(0);
        }
        let (pages, entries) = self.held_chain(head)?;
        self.forget_tails(&[b]);
        self.changing(|| {
            let mut chain = Rewriter::over(self, pages.clone());
            let mut gained = 0_i64;
            self.each_entry((&pages, entries), &mut |h, entry| {
                if entry.0 == key && self.marked(&entry.1) == Some(meta) {
                    gained = gained.saturating_sub(signed(&entry.0, &entry.1));
                    return Ok(());
                }
                chain.push(h, entry)
            })?;
            let h = hash(key);
            for (value, added) in values {
                for _ in 0..added {
                    gained = gained.saturating_add(signed(key, &value));
                    chain.push(h, (key.to_vec(), value.clone()))?;
                }
            }
            chain.finish()?.iter().try_for_each(|p| self.pool.free(self.file, *p))?;
            lock_builtin(&self.trees).remove(&meta.0);
            tree.free()?;
            Ok(gained)
        })
    }
}

#[cfg(test)]
mod tests;
