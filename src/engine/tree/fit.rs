//! \[DESIGN\] A split whose half is past the page (RULES.md D500, D31).
//! A node keeps the prefix its keys share once, so it may hold more keys
//! than would fit whole. A split's halves each keep their own prefix, and
//! the split moves to an entry at which both fit (`node/split.rs`). Where
//! none does, as when every key is long, they share a long prefix, and the
//! key added shares little of it, a half past the page is split again,
//! and so on, until every node fits. One entry always fits, as the
//! longest entry is a quarter of a page.
//!
//! The nodes are linked left to right as one split's are. The new pages
//! are written first, then the old one, so the change reaches the tree in
//! one write, as a split does (Lehman and Yao 1981, §6.2). The separators
//! after the first go up the tree after it, as the first takes the child's
//! lock with it. Until a separator is posted, its page is reached through
//! the right link of the page left of it, as the B-link tree allows (§4).
//!
//! A split that fails after it took a page, its file refusing the next,
//! gives back every page it took (RULES.md D1271). The old node is not yet
//! written over, so the tree is as it was.

use super::node::{self, Halves, KeyRef, Node};
use super::{BLinkTree, Split, corrupt, count};
use crate::disk::buffer::PageMut;
use crate::disk::pager::PageId;
use crate::error::Result;

/// \[DESIGN\] The deepest a chain of splits of one node goes (RULES.md
/// R-CF-6). A node counts at most 2^16 entries, each at most 2^16 bytes
/// whole, as a page is at most 64 KiB. So a node's content is under 2^32
/// bytes. Each split halves a part's bytes to within one entry, and one
/// entry fits a page. So no chain is deeper than 32. Past it the content
/// is malformed.
pub(super) const MOST_SPLIT_DEPTH: usize = 32;

impl BLinkTree {
    /// `content`, a node, if it fits its page. Otherwise the left part of
    /// it that fits, with the rest split off and written to new pages, each
    /// split added to `splits`.
    pub(super) fn fitted(&self, content: Vec<u8>, splits: &mut Vec<Split>) -> Result<Vec<u8>> {
        self.fitted_at(content, splits, 0)
    }

    /// As `fitted`, for a part `depth` splits down a chain.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 past `MOST_SPLIT_DEPTH`, or as `split_to_new`.
    pub(super) fn fitted_at(&self, content: Vec<u8>, splits: &mut Vec<Split>, depth: usize) -> Result<Vec<u8>> {
        if content.len() <= self.capacity {
            return Ok(content);
        }
        if depth >= MOST_SPLIT_DEPTH {
            return Err(corrupt("a node's parts are split past the deepest chain"));
        }
        let deeper = depth.saturating_add(1);
        let node = Node::parse(&content)?;
        let entries = node.entries()?;
        let (new, mut page, halves) = self.split_to_new(&node, &entries, None)?;
        splits.push(Split { separator: halves.separator, right: new, level: node.level });
        *page = self.fitted_at(halves.right, splits, deeper)?;
        drop(page);
        count(&self.counters.splits);
        self.fitted_at(halves.left, splits, deeper)
    }

    /// The halves of `node` holding `entries`, split as `node::split` does
    /// with `run`, and the new page the right half goes to, held for
    /// writing. A split that fails gives the page back.
    ///
    /// # Errors
    ///
    /// As `BufferPool::new_page` and `node::split`.
    pub(super) fn split_to_new(
        &self,
        node: &Node<'_>,
        entries: &[(KeyRef<'_>, &[u8])],
        run: Option<usize>,
    ) -> Result<(PageId, PageMut<'_>, Halves)> {
        let (new, page) = self.pool.new_page(self.file)?;
        match node::split(&node.shape(), entries, run, (new, self.capacity)) {
            Ok(halves) => Ok((new, page, halves)),
            Err(e) => {
                drop(page);
                // Never linked in, so nothing refers to it.
                let _ = self.pool.free(self.file, new);
                Err(e)
            }
        }
    }

    /// \[DESIGN\] Gives back the pages of `splits`, those a split took before
    /// it failed (RULES.md D1271). Nothing links to them, and one already
    /// written holds a leaf a row's note could be trusted to (`near.rs`).
    /// Each is emptied, so one that cannot be freed is no node. It is freed
    /// once no read holds it.
    pub(super) fn give_back(&self, splits: &[Split]) {
        for split in splits {
            if let Ok(mut page) = self.pool.write(self.file, split.right) {
                page.clear();
            }
            // Unlinked and emptied, so a failure leaves only space taken.
            let _ = self.pool.free_when_released(self.file, split.right);
        }
    }
}
