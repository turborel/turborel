//! \[DESIGN\] Bulk loading (RULES.md D31). A tree is made from entries given
//! in key order, for an index built whole while nothing else reads or
//! writes it. Leaves are filled left to right to `FILL` of a page. Each
//! one's high key is the shortest that parts it from the next
//! (`node::shortest_between`). Then each level above is made the same way,
//! from the separators of the one below, up to a new root. The first leaf
//! is the empty tree's root, so the meta page changes only once. A node is
//! left room past `FILL`, so the inserts that follow fill it before it
//! splits.
//!
//! The leaves are written as they fill, one held in memory at a time. The
//! levels above are made from their children's pages and separators, held
//! in memory, about one entry for each node below.
//!
//! Ranges of the keys may be loaded apart on many threads, each into
//! leaves of its own (`load_range`), and then joined (`join`), each
//! range's last leaf linked to the next's first (RULES.md D1568). One load
//! is one range so joined, so both fill their leaves alike.

use std::sync::atomic::Ordering;

use super::node::{self, CHILD, HEADER, Node, Shape};
use super::{BLinkTree, corrupt, meta_content};
use crate::disk::pager::PageId;
use crate::error::{Code, Result, SqlError};

/// \[DESIGN\] How full a loaded node is made, nine tenths of its page.
const FILL: (usize, usize) = (9, 10);

/// A node's entries, keys and values.
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// The leaf being filled, its page if it is not the first of its range.
struct Filling {
    id: Option<PageId>,
    entries: Entries,
    bytes: usize,
}

/// A range's first leaf, its entries and its high key and right page if
/// another follows it.
type Head = (Entries, Option<(Vec<u8>, PageId)>);

/// \[DESIGN\] (RULES.md D1568) The leaves of one range of keys loaded
/// apart, to be joined to the ranges around it (`BLinkTree::join`). Its
/// first and last leaves are held unwritten, as their links to the ranges
/// beside are not known yet.
pub struct Leaves {
    /// The first leaf's entries, and its high key and right page if
    /// another leaf follows it. None if the range has no entries.
    head: Option<Head>,
    /// The pages of the leaves after the first, in order.
    children: Vec<PageId>,
    /// The separator parting each leaf from the next, within the range.
    separators: Vec<Vec<u8>>,
    /// The last leaf, if it is not the first, and its page.
    tail: Option<(PageId, Entries)>,
}

impl Filling {
    /// The bytes it takes with an entry of `key`, of `size` bytes whole,
    /// added (`within`).
    fn with(&self, key: &[u8], size: usize) -> usize {
        within(&self.entries, self.bytes, (key, size))
    }
}

/// The bytes a node of `entries`, `bytes` with their keys whole, takes with
/// an entry of `key`, `size` bytes whole, added. Its keys are kept past the
/// prefix the first shares with `key`. In key order every key between them
/// shares that prefix too (RULES.md D500).
fn within(entries: &Entries, bytes: usize, (key, size): (&[u8], usize)) -> usize {
    let prefix = entries.first().map_or(0, |(first, _)| first.iter().zip(key).take_while(|(a, b)| a == b).count());
    let kept = entries.len().saturating_add(1).saturating_mul(prefix);
    bytes.saturating_add(size).saturating_add(prefix).saturating_sub(kept)
}

impl BLinkTree {
    /// Loads `entries`, in key order, keys unique, into the tree, which is
    /// empty, and which nothing else reads or writes until it returns.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the tree is not empty, or the keys are not in order.
    /// Also the entries' own errors and the buffer pool's.
    pub fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<u8>, Vec<u8>)>>) -> Result<()> {
        let leaves = self.load_range(entries)?;
        self.join(vec![leaves])
    }

    /// The root of the tree, which is empty.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is not; the buffer pool's.
    fn empty_root(&self) -> Result<PageId> {
        let root = PageId(self.root.load(Ordering::Acquire));
        let empty = { Node::parse(&self.pool.read(self.file, root.0)?).map(|n| n.level == 0 && n.len() == 0)? };
        if !empty {
            return Err(SqlError::new(Code::Api, "[DESIGN] a B-link tree is loaded only while it is empty"));
        }
        Ok(root)
    }

    /// The fill each loaded node is made to.
    fn target(&self) -> usize {
        self.capacity.saturating_mul(FILL.0).checked_div(FILL.1).unwrap_or_default()
    }

    /// \[DESIGN\] (RULES.md D1568) The leaves of `entries`, in key order,
    /// keys unique, of one range of the keys loaded into the empty tree, on
    /// any thread beside the other ranges. Each is filled as `load` fills
    /// its leaves, and every leaf but the first and the last is written.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the tree is not empty, or the keys are not in order.
    /// Also the entries' own errors and the buffer pool's.
    pub fn load_range(&self, entries: &mut dyn Iterator<Item = Result<(Vec<u8>, Vec<u8>)>>) -> Result<Leaves> {
        self.empty_root()?;
        let target = self.target();
        let mut made = Leaves { head: None, children: Vec::new(), separators: Vec::new(), tail: None };
        let mut leaf = Filling { id: None, entries: Vec::new(), bytes: HEADER };
        for entry in entries {
            let (key, value) = entry?;
            if leaf.entries.last().is_some_and(|(last, _)| *last >= key) {
                return Err(unordered());
            }
            let size = node::entry_size(&key, &value);
            // Room for the high key too, which is no longer than the last.
            if !leaf.entries.is_empty() && leaf.with(&key, size).saturating_add(key.len()) > target {
                let next = self.placeholder()?;
                let high = leaf.entries.last().map(|(last, _)| node::shortest_between(last, &key).to_vec()).unwrap_or_default();
                match leaf.id {
                    Some(id) => self.write_node(id, &leaf_shape(Some(&high), Some(next), self.meta), &leaf.entries)?,
                    None => made.head = Some((std::mem::take(&mut leaf.entries), Some((high.clone(), next)))),
                }
                made.children.push(next);
                made.separators.push(high);
                leaf = Filling { id: Some(next), entries: Vec::new(), bytes: HEADER };
            }
            leaf.bytes = leaf.bytes.saturating_add(size);
            leaf.entries.push((key, value));
        }
        if let Some(id) = leaf.id {
            made.tail = Some((id, leaf.entries));
        } else if !leaf.entries.is_empty() {
            made.head = Some((leaf.entries, None));
        }
        Ok(made)
    }

    /// \[DESIGN\] (RULES.md D1568) Joins `ranges`, the leaves of ranges of
    /// keys in order, into the tree, which is empty. Each range's last leaf
    /// is linked to the next's first, parted by the shortest key between
    /// them, so the leaves are those one load of every entry makes but at
    /// the ranges' ends. The first leaf is the empty tree's root, so the
    /// meta page changes only once. The levels above are made over them all.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one range's keys do not all sort before the next's.
    /// Also the buffer pool's.
    pub fn join(&self, ranges: Vec<Leaves>) -> Result<()> {
        let root = self.empty_root()?;
        let (mut children, mut separators) = (Vec::new(), Vec::new());
        let mut open: Option<(PageId, Entries)> = None;
        for range in ranges {
            let Some((entries, link)) = range.head else { continue };
            let id = if children.is_empty() { root } else { self.placeholder()? };
            let first = entries.first().map(|(key, _)| key.clone()).unwrap_or_default();
            if let Some((before, held)) = open.take() {
                let last = held.last().map(|(key, _)| key.as_slice()).unwrap_or_default();
                if last >= first.as_slice() {
                    return Err(unordered());
                }
                let high = node::shortest_between(last, &first).to_vec();
                self.write_node(before, &leaf_shape(Some(&high), Some(id), self.meta), &held)?;
                separators.push(high);
            }
            children.push(id);
            match link {
                Some((high, right)) => self.write_node(id, &leaf_shape(Some(&high), Some(right), self.meta), &entries)?,
                None => open = Some((id, entries)),
            }
            children.extend(range.children);
            separators.extend(range.separators);
            open = range.tail.or(open);
        }
        let (last, held) = open.unwrap_or((root, Vec::new()));
        self.write_node(last, &leaf_shape(None, None, self.meta), &held)?;
        if children.is_empty() {
            children.push(root);
        }
        let (target, mut level) = (self.target(), 0_u8);
        while children.len() > 1 {
            level = level.checked_add(1).ok_or_else(|| corrupt("it is too tall"))?;
            (children, separators) = self.load_level(level, &children, &separators, target)?;
        }
        let top = children.first().copied().unwrap_or(root);
        if top != root {
            *self.pool.write(self.file, self.meta)? = meta_content(top);
            self.root.store(top.0, Ordering::Release);
        }
        Ok(())
    }

    /// The nodes of `level` over `children`, `separators[i]` parting child
    /// `i` from the next. It returns their pages and the separators parting
    /// them.
    fn load_level(&self, level: u8, children: &[PageId], separators: &[Vec<u8>], target: usize) -> Result<(Vec<PageId>, Vec<Vec<u8>>)> {
        // Room for the high key, a separator of this level.
        let room = separators.iter().map(Vec::len).max().unwrap_or_default();
        let mut nodes: Vec<(PageId, Entries)> = Vec::new();
        let mut up = Vec::new();
        let (mut first, mut entries, mut bytes) = (children.first().copied().unwrap_or(PageId(0)), Vec::new(), HEADER);
        for (separator, child) in separators.iter().zip(children.iter().skip(1)) {
            let size = node::entry_size(separator, &[0; CHILD]);
            if within(&entries, bytes, (separator, size)).saturating_add(room) > target {
                // The separator goes up, and the child starts the next node.
                nodes.push((first, std::mem::take(&mut entries)));
                up.push(separator.clone());
                (first, bytes) = (*child, HEADER);
                continue;
            }
            bytes = bytes.saturating_add(size);
            entries.push((separator.clone(), child.0.to_le_bytes().to_vec()));
        }
        nodes.push((first, entries));
        let pages = nodes.iter().map(|_| self.placeholder()).collect::<Result<Vec<_>>>()?;
        for (n, ((first_child, node_entries), id)) in nodes.iter().zip(&pages).enumerate() {
            let (high, right) = (up.get(n).map(Vec::as_slice), pages.get(n.saturating_add(1)).copied());
            let shape = Shape { level, high, right, first: *first_child, tree: self.meta.0 };
            self.write_node(*id, &shape, node_entries)?;
        }
        Ok((pages, up))
    }

    /// A new page, an empty leaf until it is written.
    fn placeholder(&self) -> Result<PageId> {
        let (id, mut page) = self.pool.new_page(self.file)?;
        *page = node::build(&Shape { level: 0, high: None, right: None, first: PageId(0), tree: self.meta.0 }, &[])?;
        Ok(id)
    }

    /// Writes node `id` of `shape` holding `entries`.
    fn write_node(&self, id: PageId, shape: &Shape<'_>, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<()> {
        let refs: Vec<(&[u8], &[u8])> = entries.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
        let content = node::build(shape, &refs)?;
        if content.len() > self.capacity {
            return Err(corrupt("a node loaded is larger than its page"));
        }
        *self.pool.write(self.file, id)? = content;
        Ok(())
    }
}

/// The shape of a leaf of tree `meta` with `high` and `right`.
fn leaf_shape(high: Option<&[u8]>, right: Option<PageId>, meta: PageId) -> Shape<'_> {
    Shape { level: 0, high, right, first: PageId(0), tree: meta.0 }
}

/// The error of entries loaded out of key order.
fn unordered() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] entries loaded into a B-link tree are not in key order")
}
