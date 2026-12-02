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
//! out back. Each delete then notes the leaf it left empty or sparse,
//! with the least key deleted from it, and takes nothing out. The deletes
//! only change entries, and no delete splits a leaf, so the leaves noted
//! are those the deletes leave so, whatever the order. Once they are made,
//! the caller takes the leaves out on one thread, in the order of their
//! pages, each found again by its key. No other operation is under way,
//! so every check holds as it would for one thread, and the pages taken
//! out are freed after, in the order of their numbers. The tree then has
//! the same pages, and the same free, however the threads ran.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::node::Node;
use super::{BLinkTree, Path};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::sync::lock_builtin;

/// \[DESIGN\] Stripes of the leaves noted, by page, so deletes on many
/// threads seldom wait for each other to note one.
const STRIPES: usize = 16;

/// \[DESIGN\] The passes that free the pages taken out once no operation is
/// under way. A page taken out in epoch e is freed once the epoch is
/// e + 2, and each pass moves the epoch on by one (`Epochs::freeable`), so
/// the second frees them. The third frees those a pass kept, its file
/// failing to free them once.
const FREEING_PASSES: usize = 3;

/// Leaves noted, each with the least key deleted from it.
type Noted = BTreeMap<PageId, Vec<u8>>;

/// Whether deletes take out the leaves they leave empty or sparse, and the
/// leaves noted while they do not, in stripes by page.
pub(super) struct Held {
    on: AtomicBool,
    noted: Box<[Mutex<Noted>]>,
}

impl Default for Held {
    fn default() -> Held {
        Held { on: AtomicBool::new(false), noted: (0..STRIPES).map(|_| Mutex::default()).collect() }
    }
}

impl Held {
    /// Notes `leaf`, left empty or sparse by the delete of `key`, if the
    /// taking out is held back, and gives whether it is.
    pub(super) fn noted(&self, leaf: PageId, key: &[u8]) -> bool {
        if !self.on.load(Ordering::Acquire) {
            return false;
        }
        let at = usize::try_from(leaf.0).unwrap_or(0).checked_rem(STRIPES).unwrap_or(0);
        if let Some(stripe) = self.noted.get(at) {
            match lock_builtin(stripe).entry(leaf) {
                Entry::Occupied(mut least) => {
                    if key < least.get().as_slice() {
                        key.clone_into(least.get_mut());
                    }
                }
                Entry::Vacant(place) => {
                    place.insert(key.to_vec());
                }
            }
        }
        true
    }

    /// The leaves noted, in the order of their pages, none noted after.
    fn taken(&self) -> Vec<(PageId, Vec<u8>)> {
        let mut all: Vec<(PageId, Vec<u8>)> = self.noted.iter().flat_map(|s| std::mem::take(&mut *lock_builtin(s))).collect();
        all.sort_unstable_by_key(|(leaf, _)| *leaf);
        all
    }
}

impl BLinkTree {
    /// Holds back the taking out of the leaves its deletes leave empty or
    /// sparse, until `take_out_held`. Each is noted instead.
    pub fn hold_taking_out(&self) {
        self.held.on.store(true, Ordering::Release);
    }

    /// Takes out each leaf noted since `hold_taking_out`, in the order of
    /// their pages, then frees the pages taken out, in the order of their
    /// numbers. Deletes take out their leaves again after. It is called on
    /// one thread, with no other operation on the tree under way.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors. SQLCODE -916 if a node is malformed.
    pub fn take_out_held(&self) -> Result<()> {
        self.held.on.store(false, Ordering::Release);
        for (leaf, key) in self.held.taken() {
            let op = self.epochs.guard();
            let mut path = Path::default();
            // A leaf taken out since, its range gone right, is not found.
            if self.leaf_for_write(op.within(), &key, &mut path)? != leaf {
                continue;
            }
            let Some(&parent) = path.stack.last() else { continue };
            if self.underfull(&Node::parse(&self.page(op.within(), leaf)?)?) {
                self.unlink_under(op.within(), (leaf, &key), parent)?;
            }
        }
        for _ in 0..FREEING_PASSES {
            self.free_freeable();
        }
        Ok(())
    }
}
