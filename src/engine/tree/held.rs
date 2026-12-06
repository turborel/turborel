//! \[DESIGN\] Leaves taken out after the deletes that left them empty or
//! sparse, not by each delete (RULES.md D814, D1497). A delete that leaves
//! its leaf so takes it out at once (`reclaim.rs`, `merge.rs`), and the
//! page is freed once no operation on the tree may hold it. Deletes made
//! on many threads at once would then take out leaves, and free pages,
//! as the threads happened to meet. Whether a leaf merges hangs on how full
//! its neighbour was just then, a check made again under the locks may
//! fail and leave the leaf as it is, and a page is freed only once the
//! epoch has moved on, which hangs on the other threads' operations.
//!
//! So a caller that deletes on many threads at once may hold the taking
//! out back. Each delete then notes the leaf it left empty or sparse, with
//! the least key deleted from it and the parent its descent passed, and
//! takes nothing out. The deletes only change entries, and no delete
//! splits a leaf, so the leaves noted, and the parent of each, are those
//! the deletes leave so, whatever the order. Once they are made, the
//! caller takes the leaves out. A leaf is taken out under its parent only,
//! with its neighbours under that parent, so the leaves of one parent are
//! taken out in the order of their pages on one thread, and those of other
//! parents on other threads, as no two parents share a page those touch.
//! No other operation is under way, so every check holds as it would for
//! one thread, and the pages taken out are freed after, in the order of
//! their numbers. The tree then has the same pages, and the same free,
//! however the threads ran.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::BLinkTree;
use super::node::Node;
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::sync::lock_builtin;

/// \[DESIGN\] (RULES.md D3893) The fewest and most stripes of the leaves
/// noted, by page, so deletes on many threads seldom wait for each other
/// to note one. Deletes running at once meet with the odds
/// `sync::stripes_between` bounds, pages falling on stripes alike. The
/// sixteen it had are the least, and the most keeps a tree's stripes
/// within 8 KiB.
const STRIPES: (usize, usize) = (16, 256);

/// \[DESIGN\] The passes that free the pages taken out once no operation is
/// under way. A page taken out in epoch e is freed once the epoch is
/// e + 2, and each pass moves the epoch on by one (`Epochs::freeable`), so
/// the second frees them. The third frees those a pass kept, its file
/// failing to free them once.
const FREEING_PASSES: usize = 3;

/// Leaves noted, each with the least key deleted from it and the parent
/// that delete's descent passed.
type Noted = BTreeMap<PageId, (Vec<u8>, PageId)>;

/// A leaf noted, the least key deleted from it and its parent.
type Leaf = (PageId, Vec<u8>, PageId);

/// Whether deletes take out the leaves they leave empty or sparse, and the
/// leaves noted while they do not, in stripes by page.
pub(super) struct Held {
    on: AtomicBool,
    noted: Box<[Mutex<Noted>]>,
}

impl Default for Held {
    fn default() -> Held {
        Held {
            on: AtomicBool::new(false),
            noted: (0..crate::sync::stripes_between(STRIPES.0, STRIPES.1)).map(|_| Mutex::default()).collect(),
        }
    }
}

impl Held {
    /// Notes `leaf`, left empty or sparse by the delete of `key`, whose
    /// descent passed `parent`, if the taking out is held back, and gives
    /// whether it is. A leaf with no parent, the root, is never taken out.
    pub(super) fn noted(&self, leaf: PageId, key: &[u8], parent: Option<PageId>) -> bool {
        if !self.on.load(Ordering::Acquire) {
            return false;
        }
        let at = usize::try_from(leaf.0).unwrap_or(0).checked_rem(self.noted.len()).unwrap_or(0);
        if let (Some(stripe), Some(parent)) = (self.noted.get(at), parent) {
            match lock_builtin(stripe).entry(leaf) {
                Entry::Occupied(mut least) => {
                    if key < least.get().0.as_slice() {
                        *least.get_mut() = (key.to_vec(), parent);
                    }
                }
                Entry::Vacant(place) => {
                    place.insert((key.to_vec(), parent));
                }
            }
        }
        true
    }

    /// The leaves noted, by parent, then page, none noted after.
    fn taken(&self) -> Vec<Leaf> {
        let mut all: Vec<Leaf> = self
            .noted
            .iter()
            .flat_map(|s| std::mem::take(&mut *lock_builtin(s)))
            .map(|(leaf, (key, parent))| (leaf, key, parent))
            .collect();
        all.sort_unstable_by_key(|(leaf, _, parent)| (*parent, *leaf));
        all
    }
}

impl BLinkTree {
    /// Holds back the taking out of the leaves its deletes leave empty or
    /// sparse, until `take_out_held`. Each is noted instead.
    pub fn hold_taking_out(&self) {
        self.held.on.store(true, Ordering::Release);
    }

    /// Takes out each leaf noted since `hold_taking_out`, those of each
    /// parent in the order of their pages, on up to `threads` threads, the
    /// caller's own among them, then frees the pages taken out, in the
    /// order of their numbers, on this thread. Deletes take out their
    /// leaves again after. It is called with no other operation on the
    /// tree under way.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors. SQLCODE -916 if a node is malformed.
    /// SQLCODE -918 if a thread cannot start.
    pub fn take_out_held(&self, threads: usize) -> Result<()> {
        self.held.on.store(false, Ordering::Release);
        let noted = self.held.taken();
        let parents: Vec<&[Leaf]> = noted.chunk_by(|a, b| a.2 == b.2).collect();
        let next = AtomicUsize::new(0);
        let run = || {
            while let Some(leaves) = parents.get(next.fetch_add(1, Ordering::Relaxed)) {
                leaves.iter().try_for_each(|leaf| self.taken_out(leaf))?;
            }
            Ok(())
        };
        for done in crate::threads::on_threads("mend", threads.clamp(1, parents.len().max(1)), &run)? {
            done?;
        }
        for _ in 0..FREEING_PASSES {
            self.free_freeable();
        }
        Ok(())
    }

    /// Takes `leaf` out under its parent if it is still empty or sparse.
    /// One taken out since, its range gone right, is not its parent's
    /// child, and is left (`unlink_under`).
    fn taken_out(&self, (leaf, key, parent): &Leaf) -> Result<()> {
        let op = self.epochs.guard();
        if self.underfull(&Node::parse(&self.page(op.within(), *leaf)?)?) {
            self.unlink_under(op.within(), (*leaf, key), *parent)?;
        }
        Ok(())
    }
}
