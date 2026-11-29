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
use super::{BLinkTree, Split, count};
use crate::disk::buffer::PageMut;
use crate::disk::pager::PageId;
use crate::error::Result;

impl BLinkTree {
    /// `content`, a node, if it fits its page. Otherwise the left part of
    /// it that fits, with the rest split off and written to new pages, each
    /// split added to `splits`.
    pub(super) fn fitted(&self, content: Vec<u8>, splits: &mut Vec<Split>) -> Result<Vec<u8>> {
        if content.len() <= self.capacity {
            return Ok(content);
        }
        let node = Node::parse(&content)?;
        let entries = node.entries()?;
        let (new, mut page, halves) = self.split_to_new(&node, &entries, None)?;
        splits.push(Split { separator: halves.separator, right: new, level: node.level });
        *page = self.fitted(halves.right, splits)?;
        drop(page);
        count(&self.counters.splits);
        self.fitted(halves.left, splits)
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
