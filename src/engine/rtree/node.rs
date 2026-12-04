//! \[DESIGN\] Versioned R-link nodes. Both leaf and branch entries occupy
//! 48 bytes. Each holds four f64 bounds, an id, and a count (leaf) or a
//! split stamp (branch). Coordinates retain all their bits; there is no inward
//! rounding that could make a search miss an entry. A leaf entry whose
//! count has its high bit set stands for the rows of its rectangle moved
//! to the overflow tree, its id their generation and the rest of its
//! count how many rows (`overflow.rs`, RULES.md D2752).

use crate::bytes::{Put, Reader};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::spatial::Bounds;

use super::corrupt;

/// The independently versioned R-link page format.
const FORMAT: u8 = 1;
/// Format, level, flags, stamp, right link and entry count.
pub(super) const HEADER: usize = 23;
/// Four coordinates followed by two u64 fields.
pub(super) const ENTRY_BYTES: usize = 48;
/// An absent sibling; the pager never allocates this page number.
const NO_PAGE: u64 = u64::MAX;
/// The flags byte's bit of an unposted split.
const PENDING: u8 = 1;
/// The flags byte's bit of a node taken out of the tree.
const RETIRED: u8 = 2;
/// A corrupt tree cannot cause an unbounded descent or cursor stack.
pub(super) const MAX_LEVEL: u8 = 63;
/// The bytes of each field of an entry, an f64's or a u64's.
const WORD: usize = 8;
/// An entry's fields, four coordinates, an id and a count or stamp.
const ENTRY_WORDS: usize = 6;
/// The bit of a leaf entry's count that marks the rows of its rectangle
/// held in the overflow tree. An ordinary count stays below it.
pub(super) const OVERFLOWED: u64 = 1 << 63;

#[derive(Clone, Copy, Debug)]
pub(super) struct Entry {
    pub(super) bounds: Bounds,
    /// Row number at a leaf; child page number in a branch.
    pub(super) id: u64,
    /// Reference count at a leaf; expected split stamp in a branch.
    pub(super) value: u64,
}

impl Entry {
    /// Whether it is a leaf's entry for rows held in the overflow tree,
    /// its id their generation (`overflow.rs`).
    pub(super) fn overflowed(&self) -> bool {
        self.value & OVERFLOWED != 0
    }

    /// The rows it stands for at a leaf, its count's low bits for rows
    /// held in the overflow tree, else one.
    pub(super) fn rows(&self) -> u64 {
        if self.overflowed() { self.value & !OVERFLOWED } else { 1 }
    }
}

pub(super) struct Node {
    pub(super) level: u8,
    pub(super) stamp: u64,
    pub(super) right: Option<PageId>,
    /// The right sibling has not yet been posted to the parent. Readers
    /// need only stamps; writers finish this split before adding entries.
    pub(super) pending: bool,
    /// Taken out of the tree by reclamation (`reclaim.rs`). Its entries
    /// are frozen for scans that still hold it, and writers start again.
    pub(super) retired: bool,
    /// A leaf holds an entry standing for overflow rows, as its parse
    /// found, so a scan of a leaf of none looks for them at no entry
    /// (RULES.md D2894). Only scans read it, and they read parsed nodes,
    /// so a writer changing entries in memory need not keep it.
    pub(super) overflowing: bool,
    pub(super) entries: Vec<Entry>,
}

impl Node {
    pub(super) fn empty(stamp: u64, level: u8) -> Node {
        Node { level, stamp, right: None, pending: false, retired: false, overflowing: false, entries: Vec::new() }
    }

    #[cfg(test)]
    pub(super) fn parse(bytes: &[u8]) -> Result<Node> {
        let mut node = Node::empty(0, 0);
        node.parse_into(bytes)?;
        Ok(node)
    }

    /// Becomes the node `bytes` hold, reusing its entries' allocation. The
    /// header is read field by field. The entries, fixed 48-byte records,
    /// are read as whole 8-byte words. Each entry is checked for finite,
    /// ordered bounds, and a leaf entry for a nonzero count or rows.
    pub(super) fn parse_into(&mut self, bytes: &[u8]) -> Result<()> {
        let mut r = Reader::new(bytes, "R-link node");
        let (level, stamp, right, flags, count) = header(&mut r)?;
        let pending = flags & PENDING != 0;
        let expected = count.checked_mul(ENTRY_BYTES).and_then(|n| n.checked_add(HEADER));
        if expected != Some(bytes.len()) || pending && right == NO_PAGE {
            return Err(r.corrupt("its length or split link is invalid"));
        }
        let (words, partial) = r.rest().as_chunks::<WORD>();
        let (records, rest) = words.as_chunks::<ENTRY_WORDS>();
        if !partial.is_empty() || !rest.is_empty() {
            return Err(corrupt("its entries end inside a record"));
        }
        // Every entry is read and judged with no branch, and the node is
        // refused after if any is unsound, so the loop keeps no result.
        self.entries.clear();
        let (mut sound, mut counted, mut values) = (true, true, 0_u64);
        self.entries.extend(records.iter().map(|[min_x, min_y, max_x, max_y, id, value]| {
            let [min_x, min_y, max_x, max_y] = [min_x, min_y, max_x, max_y].map(|w| f64::from_bits(u64::from_le_bytes(*w)));
            let (bounds, judged) = Bounds::judged([min_x, min_y], [max_x, max_y]);
            let (id, value) = (u64::from_le_bytes(*id), u64::from_le_bytes(*value));
            sound &= judged;
            counted &= value & !OVERFLOWED != 0;
            values |= value;
            Entry { bounds, id, value }
        }));
        if !sound {
            self.entries.clear();
            return Err(corrupt("its bounds are invalid"));
        }
        if level == 0 && !counted {
            self.entries.clear();
            return Err(corrupt("a leaf entry has no references"));
        }
        self.overflowing = level == 0 && values & OVERFLOWED != 0;
        (self.level, self.stamp, self.pending) = (level, stamp, pending);
        self.retired = flags & RETIRED != 0;
        self.right = (right != NO_PAGE).then_some(PageId(right));
        Ok(())
    }

    /// The level a node's page records, from its header alone, with the
    /// header's own checks.
    pub(super) fn level_of(bytes: &[u8]) -> Result<u8> {
        header(&mut Reader::new(bytes, "R-link node")).map(|(level, ..)| level)
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>> {
        let count = u32::try_from(self.entries.len()).map_err(|_| corrupt("a node has too many entries"))?;
        let mut bytes = Vec::with_capacity(HEADER.saturating_add(self.entries.len().saturating_mul(ENTRY_BYTES)));
        bytes.put_u8(FORMAT);
        bytes.put_u8(self.level);
        bytes.put_u8(if self.pending { PENDING } else { 0 } | if self.retired { RETIRED } else { 0 });
        bytes.put_u64(self.stamp);
        bytes.put_u64(self.right.map_or(NO_PAGE, |p| p.0));
        bytes.put_u32(count);
        for e in &self.entries {
            for coordinate in e.bounds.lower().into_iter().chain(e.bounds.upper()) {
                bytes.put_u64(coordinate.to_bits());
            }
            bytes.put_u64(e.id);
            bytes.put_u64(e.value);
        }
        Ok(bytes)
    }

    pub(super) fn bounds(&self) -> Option<Bounds> {
        self.entries.iter().map(|e| e.bounds).reduce(Bounds::union)
    }
}

/// A node header's level, stamp, right link, flags and entry
/// count, with its format, level and flags checked.
fn header(r: &mut Reader<'_>) -> Result<(u8, u64, u64, u8, usize)> {
    let format = r.u8()?;
    let level = r.u8()?;
    let flags = r.u8()?;
    if format != FORMAT || level > MAX_LEVEL || flags > PENDING | RETIRED {
        return Err(r.corrupt("its format, level or flags are invalid"));
    }
    let stamp = r.u64()?;
    let right = r.u64()?;
    let count = usize::try_from(r.u32()?).map_err(|_| r.corrupt("its count does not fit"))?;
    Ok((level, stamp, right, flags, count))
}
