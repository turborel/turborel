//! \[DESIGN\] Copies of leaves that are read far more than they are
//! written, kept per thread (RULES.md D858). A latched read writes a word
//! every reader of the leaf shares, so a leaf every thread reads would move
//! one cache line between all of them. A leaf's copy is read as an inner
//! node's is (`inner.rs`, D502). While the leaf's frame is at the version
//! the copy was taken at (`disk/buffer/versions.rs`), the copy is exactly
//! the leaf's content. The read then takes no latch and writes no shared
//! word.
//!
//! A copy is safe by the version alone. The version moves on as the
//! frame's latch is taken exclusively, before a byte of the page changes
//! or the frame is given another page, and a copy is taken under the
//! latch held shared. So a copy whose version still holds was read whole,
//! between two writes, and no write has begun since. A read from it is a
//! read under the latch let go at that moment.
//!
//! A leaf is copied only once the thread has read it latched and found it
//! unchanged since its last read of it, `SEEN` times in a row. A leaf
//! found changed counts a strike, and each strike doubles the reads in a
//! row it then needs. So a leaf written as often as it is read is never
//! copied. One written now and then is copied again only after many reads
//! that would each have used the copy.
//!
//! A thread keeps at most `KEPT` leaves, each in the place its page's
//! hash gives it, so a copy is found with one hash and no map. A leaf new
//! to a place takes it from another, but a copy read since the last leaf
//! asked for its place is spared once.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::inner::Read;
use super::node::{Node, Parsed};
use crate::disk::buffer::{BufferPool, FileId, Stamp, Tally};
use crate::error::Result;

/// \[DESIGN\] The leaves a thread keeps track of, copied or not, across
/// every tree it reads. That is at most 1 MiB of copies of 8 KiB pages. It
/// is a power of two, as a place is the top bits of a hash.
pub(super) const KEPT: usize = 128;
/// \[DESIGN\] The most copies a thread keeps, its inner nodes' and its
/// leaves', 3 MiB of 8 KiB pages (RULES.md D502, D858, D3910).
pub(crate) const MOST_COPIES: usize = super::inner::KEPT.saturating_add(KEPT);
/// \[DESIGN\] The copies every thread may keep now, at most `MOST_COPIES`.
/// A server lowers it as its connections' memory runs short (RULES.md
/// D3910), and a thread keeping more drops the rest at its next read.
static COPIES: AtomicUsize = AtomicUsize::new(MOST_COPIES);
/// The bits of a hash that are not a place.
const SHIFT: u32 = u64::BITS - KEPT.trailing_zeros();
/// \[DESIGN\] The latched reads in a row that must find a leaf unchanged
/// before it is copied, with no strike against it. So the third read of a
/// leaf no one wrote copies it, as a scan's does (`near.rs`).
const SEEN: u32 = 2;
/// \[DESIGN\] The most strikes counted against a leaf. With them it needs
/// 128 unchanged reads in a row, which only a leaf read some hundred times
/// for each write passes.
const MOST_STRIKES: u32 = 6;

/// What a thread knows of one leaf. That is its page, the stamp of its last
/// latched read, the latched reads in a row that found that stamp, and the
/// times it was found changed. It also holds its copy with its header as
/// parsed, if it has one, and whether the copy was read since its place was
/// asked for.
struct Leaf {
    file: FileId,
    id: u64,
    stamp: Stamp,
    seen: u32,
    strikes: u32,
    copy: Option<(Rc<[u8]>, Parsed)>,
    used: bool,
}

impl Leaf {
    /// Notes a latched read of it with `stamp`, its content `page`. It is
    /// copied if it has been found unchanged often enough.
    fn read_latched(&mut self, stamp: Stamp, page: &[u8]) {
        if self.stamp == stamp {
            self.seen = self.seen.saturating_add(1);
        } else {
            // Written, or moved to another frame, since it was read.
            (self.stamp, self.seen, self.copy) = (stamp, 0, None);
            self.strikes = self.strikes.saturating_add(1).min(MOST_STRIKES);
        }
        let needed = SEEN.checked_shl(self.strikes).unwrap_or(u32::MAX);
        if self.seen < needed || self.copy.is_some() {
            return;
        }
        // Only a leaf in its tree is worth a copy. Any other page a read may
        // be sent to is read latched.
        if let Ok(node) = Node::parse(page)
            && node.level == 0
            && !node.deleted
        {
            (self.copy, self.used) = (Some((Rc::from(page), node.parsed())), true);
        }
    }
}

thread_local! {
    static LEAVES: RefCell<Vec<Option<Leaf>>> = const { RefCell::new(Vec::new()) };
}

/// \[DESIGN\] Has every thread keep at most `copies` copies from its
/// next read on, a third of them leaves (RULES.md D3910). A unit test
/// keeps its own instead (`keep_copies_here`).
#[cfg(not(test))]
pub(crate) fn keep_copies(copies: usize) {
    COPIES.store(copies.min(MOST_COPIES), Ordering::Relaxed);
}

/// The copies every thread may keep now, or this thread in a unit test
/// that set its own.
fn copies_kept() -> usize {
    #[cfg(test)]
    if let Some(here) = HERE.with(std::cell::Cell::get) {
        return here;
    }
    COPIES.load(Ordering::Relaxed)
}

#[cfg(test)]
thread_local! {
    /// The copies a unit test has its thread keep, leaving the others'.
    static HERE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Has this thread keep at most `copies` copies, or as every thread does
/// for none, in a unit test.
#[cfg(test)]
pub(super) fn keep_copies_here(copies: Option<usize>) {
    HERE.with(|here| here.set(copies));
}

/// The leaves' places a thread may use now, a third of the copies it may
/// keep, all of them by default.
fn places() -> usize {
    copies_kept().checked_div(3).unwrap_or(0).min(KEPT)
}

/// The inner nodes a thread may keep copies of now, the copies it may
/// keep less its leaves' places.
pub(super) fn inner_kept() -> usize {
    copies_kept().saturating_sub(places()).min(super::inner::KEPT)
}

/// The place among a thread's leaves of the page whose hash is `hash`
/// (`BufferPool::page_hash`, XXH3-64 of its file and number, RULES.md
/// D460). It is the hash's top bits. The pool places the page by the same
/// hash, so a read of a leaf hashes its page once (D951).
fn place(hash: u64) -> usize {
    usize::try_from(hash.checked_shr(SHIFT).unwrap_or_default()).unwrap_or_default()
}

/// The thread's copy of page `id` of `file`, whose hash is `hash`, if it
/// has one that is still the page's content.
pub(super) fn current_at(pool: &BufferPool, (file, id): (FileId, u64), hash: u64) -> Option<(Rc<[u8]>, Parsed)> {
    LEAVES.with(|leaves| {
        let mut leaves = leaves.try_borrow_mut().ok()?;
        // Fewer places than the thread may use now are read latched, so
        // `seen_at` drops the rest.
        if leaves.len() > places() {
            return None;
        }
        let leaf = leaves.get_mut(place(hash))?.as_mut().filter(|leaf| (leaf.file, leaf.id) == (file, id))?;
        let (bytes, parsed) = leaf.copy.as_ref().filter(|_| pool.unchanged(file, id, leaf.stamp))?;
        let found = (Rc::clone(bytes), *parsed);
        leaf.used = true;
        Some(found)
    })
}

/// Notes that the thread read page `id` of `file`, whose hash is `hash`,
/// latched, with `stamp`, its content `page`, and copies it once it is
/// due (`Leaf::read_latched`).
pub(super) fn seen_at((file, id, stamp): (FileId, u64, Stamp), page: &[u8], hash: u64) {
    LEAVES.with(|leaves| {
        let Ok(mut leaves) = leaves.try_borrow_mut() else { return };
        let places = places();
        if leaves.len() != places {
            leaves.resize_with(places, || None);
        }
        let Some(slot) = leaves.get_mut(place(hash)) else { return };
        if let Some(leaf) = slot.as_mut() {
            if (leaf.file, leaf.id) == (file, id) {
                return leaf.read_latched(stamp, page);
            }
            // A copy read since its place was last asked for is spared once.
            if leaf.copy.is_some() && leaf.used {
                leaf.used = false;
                return;
            }
        }
        *slot = Some(Leaf { file, id, stamp, seen: 0, strikes: 0, copy: None, used: false });
    });
}

/// Notes `read`, page `id` of `file` whose hash is `hash`, a leaf a
/// descent read, if it was read latched, as `seen_at` notes it.
pub(super) fn noted(read: &Read<'_>, (file, id): (FileId, u64), hash: u64) {
    if let Read::Held(page, stamp) = read {
        seen_at((file, id, *stamp), page, hash);
    }
}

/// Page `id` of `file` in `pool`, where a leaf is looked for. It is the
/// thread's copy if that is current. Else it is the page latched, as
/// `read_tallied` reads it, and noted as read.
pub(super) fn read<'p>(pool: &'p BufferPool, (file, id): (FileId, u64), tally: Option<&Tally>) -> Result<Read<'p>> {
    let hash = BufferPool::page_hash(file, id);
    if let Some((bytes, parsed)) = current_at(pool, (file, id), hash) {
        return Ok(Read::Copied(bytes, parsed));
    }
    let (page, stamp) = pool.read_stamped_at((file, id), hash, tally)?;
    seen_at((file, id, stamp), &page, hash);
    Ok(Read::Held(page, stamp))
}

/// As `read`, of a page whose number is only a guess. It is none if no
/// frame holds it, and nothing is read from the file
/// (`BufferPool::read_resident`).
/// A copy still current is of a page a frame holds.
pub(super) fn read_resident(pool: &BufferPool, (file, id): (FileId, u64)) -> Result<Option<Read<'_>>> {
    let hash = BufferPool::page_hash(file, id);
    if let Some((bytes, parsed)) = current_at(pool, (file, id), hash) {
        return Ok(Some(Read::Copied(bytes, parsed)));
    }
    let Some(page) = pool.read_resident_at(file, id, hash)? else { return Ok(None) };
    let stamp = pool.stamp_of(&page);
    seen_at((file, id, stamp), &page, hash);
    Ok(Some(Read::Held(page, stamp)))
}

/// The pages the thread has copies of, for tests.
#[cfg(test)]
pub(super) fn copied() -> Vec<(FileId, u64)> {
    LEAVES.with(|leaves| leaves.borrow().iter().flatten().filter(|leaf| leaf.copy.is_some()).map(|leaf| (leaf.file, leaf.id)).collect())
}
