//! \[DESIGN\] Copies of inner nodes, kept per thread (RULES.md D502). A
//! descent reads an inner node from its copy while the node's frame is at
//! the version the copy was taken at (`disk/buffer/versions.rs`). So it
//! takes no latch and writes no shared word on the way down. Leis et al.,
//! "The ART of Practical Synchronization", 2016, section 3, validate a
//! node's version the same way, there over the node itself.
//!
//! A copy read is exactly the node's content now, as the version moves on
//! before any change. So a descent from it goes where one through the
//! latch would. A leaf is not copied here. A read of one takes its latch,
//! unless the thread reads it often and finds it unchanged (`leaves.rs`).
//!
//! A node is copied only once the thread has read it latched twice at one
//! stamp (`admitted.rs`, RULES.md D3705). Any other node a descent reads
//! in place, under its latch held shared. A copy's bytes are the pool's,
//! kept once for every thread that copies the node at that stamp
//! (`disk/buffer/copies.rs`, D3706), and the thread holds them through a
//! count of its own, so a read of a copy moves no count another thread
//! shares.
//!
//! Each copy keeps the node's header as parsed beside it (RULES.md D840),
//! so a descent through it reads no header and checks nothing again, as a
//! leaf's copy does (D808).
//!
//! A thread keeps 256 copies, found by their page, across all the trees it
//! reads. The one to give way is chosen by a clock bit set as a descent
//! reads it (RULES.md D807).

mod admitted;

use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::node::{Node, Parsed, child_in};
use super::{BLinkTree, Within, leaves};
use crate::disk::buffer::{BufferPool, FileId, PageRef, Stamp, Tally};
use crate::error::Result;
use crate::hash::xxhash::{Xxh3BuildHasher, Xxh3Map};

/// \[DESIGN\] The copies a thread keeps, across every tree it reads (RULES.md
/// D807). They hold the roots and the levels below them of the tables a
/// transaction mix reads together. Their bytes are shared with the other
/// threads that keep them (D3706).
pub(super) const KEPT: usize = 256;
/// \[DESIGN\] The most levels a descent through the copies goes down. A
/// tree of four entries a node, the fewest a node holds, is no taller over
/// 2^32 pages. A taller one is descended node by node.
const LEVELS: usize = 16;

/// A copy's bytes. They are the pool's, shared by the threads that keep
/// the page at one stamp (`BufferPool::shared_copy`), held by the thread
/// through a count of its own, which only it moves.
pub(super) type Bytes = Rc<Arc<[u8]>>;

/// A copy of page `id` of `file`, read with `stamp`, and its clock bit,
/// set when a descent reads it and cleared as the hand passes.
struct Copy {
    file: FileId,
    id: u64,
    stamp: Stamp,
    bytes: Bytes,
    /// The same bytes, held here so a walk through the copy reaches them
    /// with one load, not through the thread's count first.
    shared: Arc<[u8]>,
    parsed: Parsed,
    used: bool,
}

/// A thread's copies, where each is by its page, and the clock's hand.
struct Copies {
    kept: Vec<Copy>,
    at: Xxh3Map<(FileId, u64), usize>,
    hand: usize,
}

impl Default for Copies {
    fn default() -> Copies {
        Copies { kept: Vec::new(), at: Xxh3Map::with_hasher(Xxh3BuildHasher::with_seed(0)), hand: 0 }
    }
}

impl Copies {
    /// The place of a copy to give way, by CLOCK (Corbató, 1968). It is the
    /// first the hand finds unused, and the hand clears the bits it passes.
    fn victim(&mut self) -> usize {
        loop {
            let at = self.hand;
            self.hand = at.checked_add(1).and_then(|n| n.checked_rem(self.kept.len())).unwrap_or(0);
            let Some(copy) = self.kept.get_mut(at) else { return 0 };
            if !copy.used {
                return at;
            }
            copy.used = false;
        }
    }

    /// Keeps `bytes`, page `id` of `file` read with `stamp`, at the page's
    /// place, or a free one, or the victim's.
    fn put(&mut self, (file, id, stamp): (FileId, u64, Stamp), bytes: Bytes, parsed: Parsed) {
        let found = self.at.get(&(file, id)).copied();
        if found.is_none() && self.kept.len() < KEPT {
            self.at.insert((file, id), self.kept.len());
            let shared = Arc::clone(&*bytes);
            self.kept.push(Copy { file, id, stamp, bytes, shared, parsed, used: true });
            return;
        }
        let at = found.unwrap_or_else(|| self.victim());
        let Some(old) = self.kept.get_mut(at) else { return };
        if (old.file, old.id) != (file, id) {
            self.at.remove(&(old.file, old.id));
            self.at.insert((file, id), at);
        }
        let shared = Arc::clone(&*bytes);
        *old = Copy { file, id, stamp, bytes, shared, parsed, used: true };
    }
}

thread_local! {
    static COPIES: RefCell<Copies> = RefCell::default();
}

/// A node's page as a descent reads it, latched in its frame or as a copy
/// with its header as parsed.
pub(super) enum Read<'p> {
    Held(PageRef<'p>, Stamp),
    Copied(Bytes, Parsed),
}

impl Read<'_> {
    /// The node it holds. A copy's is made from its header as parsed, with
    /// no check made again. A latched one is parsed.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if a page latched is not a node.
    pub(super) fn node(&self) -> Result<Node<'_>> {
        match self {
            Read::Held(page, _) => Node::parse(page),
            Read::Copied(bytes, parsed) => Node::parsed_again(bytes, parsed).map_or_else(|| Node::parse(bytes), Ok),
        }
    }
}

impl Deref for Read<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Read::Held(page, _) => page,
            Read::Copied(bytes, _) => &bytes[..],
        }
    }
}

/// Page `id` of `file` in `pool`, from a copy still current if `copied`
/// and the thread keeps one. Otherwise it is read latched, as
/// `read_tallied` reads it.
#[cfg(test)]
pub(super) fn read<'p>(pool: &'p BufferPool, (file, id): (FileId, u64), tally: Option<&Tally>, copied: bool) -> Result<Read<'p>> {
    if let Some((bytes, parsed)) = copied.then(|| current(pool, file, id)).flatten() {
        return Ok(Read::Copied(bytes, parsed));
    }
    let (page, stamp) = pool.read_stamped(file, id, tally)?;
    Ok(Read::Held(page, stamp))
}

/// The thread's copy of page `id` of `file`, if it is still current, with
/// its clock bit set.
fn current(pool: &BufferPool, file: FileId, id: u64) -> Option<(Bytes, Parsed)> {
    COPIES.with(|copies| {
        let mut copies = copies.try_borrow_mut().ok()?;
        let copy = copies.current(pool, (file, id))?;
        Some((Rc::clone(&copy.bytes), copy.parsed))
    })
}

impl Copies {
    /// Its copy of page `id` of `file`, if it is still current, with its
    /// clock bit set.
    fn current(&mut self, pool: &BufferPool, (file, id): (FileId, u64)) -> Option<&Copy> {
        let Copies { kept, at, .. } = self;
        let copy = kept.get_mut(*at.get(&(file, id))?).filter(|c| pool.unchanged(file, id, c.stamp))?;
        copy.used = true;
        Some(copy)
    }
}

/// Page `id` of `file` as a descent reads it. If `leaf`, the page may be a
/// leaf and is read from the thread's copy of the leaf when one is still
/// current (`leaves.rs`, RULES.md D858). Else, if `copied`, it is read from
/// the thread's copy of an inner node. Else it is read latched. `hash` is
/// the page's (`BufferPool::page_hash`), made once for the leaf's place and
/// the pool's (D951).
pub(super) fn read_at<'p>(
    pool: &'p BufferPool,
    (file, id, hash): (FileId, u64, u64),
    tally: Option<&Tally>,
    (copied, leaf): (bool, bool),
) -> Result<Read<'p>> {
    if let Some((bytes, parsed)) = leaf.then(|| leaves::current_at(pool, (file, id), hash)).flatten() {
        return Ok(Read::Copied(bytes, parsed));
    }
    if let Some((bytes, parsed)) = copied.then(|| current(pool, file, id)).flatten() {
        return Ok(Read::Copied(bytes, parsed));
    }
    let (page, stamp) = pool.read_stamped_at((file, id), hash, tally)?;
    Ok(Read::Held(page, stamp))
}

/// \[DESIGN\] The child of inner node `id` of `file` whose range holds
/// `key`, and the node's level (RULES.md D955). It is read from the
/// thread's copy of the node, with no node made of it (`node/lean.rs`) and
/// no count of the copy's holders moved. It is none if the thread keeps no
/// copy still current, or the copy is no inner node whose range holds
/// `key`.
#[inline]
fn child_in_copy(pool: &BufferPool, (file, id): (FileId, u64), key: &[u8]) -> Option<(u64, u8)> {
    COPIES.with(|copies| {
        let mut copies = copies.try_borrow_mut().ok()?;
        child_in(&copies.current(pool, (file, id))?.shared, key)
    })
}

impl BLinkTree {
    /// \[DESIGN\] The leaf `key` is in, found from the root down through
    /// the thread's copies of the inner nodes, and below the root through
    /// each node read in place under its latch where the thread keeps no
    /// copy of it still current (RULES.md D955, D3707). Each node used is
    /// its content at that moment, an inner node whose range holds `key`,
    /// at the level its parent says. So the leaf is the one a descent that
    /// latched each node then would reach, and its range begins before
    /// `key`. A root with no copy is given itself, as it may be a leaf,
    /// which the caller checks. It is none where a node does not hold
    /// `key`'s range, as past a split not yet posted, and the caller then
    /// descends. The caller is in the tree's epoch, so no page reached is
    /// freed under it.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors.
    pub(super) fn leaf_by_copies(&self, _within: Within<'_>, key: &[u8]) -> Result<Option<u64>> {
        let root = self.root.load(Ordering::Acquire);
        let (mut id, mut above) = (root, None::<u8>);
        for _ in 0..LEVELS {
            let (child, level) = match child_in_copy(&self.pool, (self.file, id), key) {
                Some(found) => found,
                None if id == root => return Ok(Some(root)),
                None => match self.child_in_place(id, key)? {
                    Some(found) => found,
                    None => return Ok(None),
                },
            };
            if above.is_some_and(|above| level.checked_add(1) != Some(above)) {
                return Ok(None);
            }
            if level == 1 {
                return Ok(Some(child));
            }
            (id, above) = (child, Some(level));
        }
        Ok(None)
    }

    /// The child of inner node `id` whose range holds `key`, and the node's
    /// level, read in place under its latch, as the thread keeps no current
    /// copy of it. The read counts toward its copy (`admitted.rs`, RULES.md
    /// D3705). It is none if the node is no inner node whose range holds
    /// `key`.
    fn child_in_place(&self, id: u64, key: &[u8]) -> Result<Option<(u64, u8)>> {
        let hash = BufferPool::page_hash(self.file, id);
        let (page, stamp) = self.pool.read_stamped_at((self.file, id), hash, Some(&self.tally))?;
        let Some(found) = child_in(&page, key) else { return Ok(None) };
        let again = admitted::again((self.file, id, stamp), hash);
        if again && let Ok(node) = Node::parse(&page) {
            keep_page(&self.pool, &page, (self.file, id), node.parsed());
        }
        Ok(Some(found))
    }
}

/// Keeps a copy of inner node `page`, page `id` of `file`, held for
/// reading, whose header parsed is `parsed`. Its bytes are the pool's
/// (D3706). A copy kept already of the page gives way to it, else the one
/// the clock finds unused (D807).
fn keep_page(pool: &BufferPool, page: &PageRef<'_>, (file, id): (FileId, u64), parsed: Parsed) {
    let (bytes, stamp) = pool.shared_copy(page);
    COPIES.with(|copies| {
        if let Ok(mut copies) = copies.try_borrow_mut() {
            copies.put((file, id, stamp), Rc::new(bytes), parsed);
        }
    });
}

/// Notes `read`, inner node page `id` of `file` whose hash is `hash`, a
/// descent read, whose header parsed is `parsed`. Read latched at the
/// stamp of the thread's last latched read of it, it is copied (RULES.md
/// D3705). Else only its stamp is kept, for its next read.
pub(super) fn noted(pool: &BufferPool, read: &Read<'_>, (file, id, hash): (FileId, u64, u64), parsed: Parsed) {
    let Read::Held(page, stamp) = read else { return };
    let again = admitted::again((file, id, *stamp), hash);
    if again {
        keep_page(pool, page, (file, id), parsed);
    }
}

/// Keeps a copy of `read`, page `id` of `file`, an inner node read
/// latched, whose header parsed is `parsed`, at its first read, for tests.
#[cfg(test)]
pub(super) fn keep(pool: &BufferPool, read: &Read<'_>, (file, id): (FileId, u64), parsed: Parsed) {
    if let Read::Held(page, _) = read {
        keep_page(pool, page, (file, id), parsed);
    }
}

/// The pages of the copies the thread keeps, for tests.
#[cfg(test)]
pub(super) fn kept() -> Vec<(FileId, u64)> {
    COPIES.with(|copies| copies.borrow().kept.iter().map(|c| (c.file, c.id)).collect())
}
