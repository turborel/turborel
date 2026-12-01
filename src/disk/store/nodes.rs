//! \[DESIGN\] The nodes above a large file's leaves (RULES.md D1532,
//! D1631). A file of more than `INLINE_LEAVES` leaves is named through a
//! root, and a root names at most `NODE_REFS` of the level below it. So a
//! file of more leaves has nodes between, each naming `NODE_REFS` leaves
//! or nodes, as many levels as it needs. A sync puts again the nodes above
//! the leaves it changed, one of each level for a leaf, and the root, so
//! what it puts is bounded by the levels, never by the file's size.
//!
//! A node is a Root object, named as a root is, by its file and its
//! version, which no other object of its space shares. Its body is its
//! level and then a list (`tree.rs`).
//!
//! ```text
//! node:  level u8 (1 names leaves, more names nodes of one level less),
//!        table, list
//! ```

use std::collections::BTreeSet;
use std::sync::Arc;

use super::frame::{Framed, frame, unframe};
use super::keys::Kind;
use super::manifest::Leaves;
use super::space::Space;
use super::tree::{INLINE_LEAVES, Ref, Refs, Table, get_refs, get_table};
use super::{Shared, get, put_new};
use crate::bytes::Reader;
use crate::error::Result;

/// \[DESIGN\] The refs a node or root names at most, 1,024, as many as a
/// leaf names chunks (`LEAF_CHUNKS`). A node is then about 12 KiB, and
/// three levels name the 2^24 leaves of a file of 1 PiB.
pub const NODE_REFS: u64 = 1 << 10;
/// \[DESIGN\] The most levels a root may be of (RULES.md R-CF-6). Four
/// name 2^40 leaves, past the 2^38 of a file of 2^64 bytes.
const MAX_LEVELS: u8 = 4;

/// \[DESIGN\] A file's tree as its last sync left it. These are its
/// leaves and, for a root of more than one level, the nodes between, by
/// level from the first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Tree {
    /// Its leaves.
    pub(crate) leaves: Refs,
    /// The nodes below its root, `nodes[0]` those of level 1.
    pub(crate) nodes: Vec<Refs>,
}

/// A node's body, of `level`, naming `refs`.
pub(crate) fn encode_node(level: u8, refs: &[Option<Ref>]) -> Vec<u8> {
    let mut table = Table::default();
    table.add_all(refs);
    let mut out = vec![level];
    table.put(&mut out);
    table.put_refs(&mut out, refs);
    out
}

/// The level of node body `body`, and the refs it names.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed, or of no level a root may be of.
pub(crate) fn decode_node(body: &[u8]) -> Result<(u8, Refs)> {
    let mut r = Reader::new(body, "a store's node");
    let level = r.u8()?;
    if level == 0 || level > MAX_LEVELS {
        return Err(r.corrupt("its level is none a root may be of"));
    }
    let origins = get_table(&mut r)?;
    let refs = get_refs(&mut r, &origins)?;
    r.finish()?;
    Ok((level, refs))
}

/// The levels of root a file of `leaves` leaves has, at least 1.
pub(crate) fn height(leaves: u64) -> u8 {
    let mut level = 1;
    let mut named = NODE_REFS;
    while named < leaves && level < MAX_LEVELS {
        named = named.saturating_mul(NODE_REFS);
        level = level.saturating_add(1);
    }
    level
}

/// The node `r`, of the level `level` expected.
fn fetch_node(shared: &Shared, r: &Ref, level: u8) -> Result<Refs> {
    let name = r.key(Kind::Root, 0);
    let (found, refs) = decode_node(unframe(Framed::Root, &name, &get(shared, &name)?)?)?;
    if found != level {
        return Err(super::frame::damaged(&name, &format!("it is of level {found}, where one of level {level} is named")));
    }
    Ok(refs)
}

/// The tree `leaves` names, its root and nodes fetched if it has them.
///
/// # Errors
///
/// SQLCODE -915 if the store cannot be read; -916 if a node is damaged.
pub(crate) fn tree_of(shared: &Shared, leaves: &Leaves) -> Result<Tree> {
    let root = match leaves {
        Leaves::Inline(refs) => return Ok(Tree { leaves: refs.clone(), nodes: Vec::new() }),
        Leaves::Rooted(root) => root,
    };
    let name = root.key(Kind::Root, 0);
    let (top, mut level_refs) = decode_node(unframe(Framed::Root, &name, &get(shared, &name)?)?)?;
    let mut nodes = Vec::new();
    for level in (1..top).rev() {
        let mut below = Refs::new();
        for r in level_refs.iter().flatten() {
            below.extend(fetch_node(shared, r, level)?);
        }
        nodes.push(std::mem::replace(&mut level_refs, below));
    }
    nodes.reverse();
    Ok(Tree { leaves: level_refs, nodes })
}

/// \[DESIGN\] What a sync puts of the levels above a file's leaves.
pub(crate) struct Above<'a> {
    /// The leaf at each place, as the sync leaves it.
    pub(crate) leaf: &'a dyn Fn(u64) -> Option<Ref>,
    /// The leaves the file has after it.
    pub(crate) count: u64,
    /// The leaves it had before.
    pub(crate) was: u64,
    /// The leaves it put again.
    pub(crate) touched: &'a BTreeSet<u64>,
}

/// \[DESIGN\] Where a sync puts nodes, and the versions it gave them.
pub(crate) struct Putting<'a> {
    /// The store.
    pub(crate) shared: &'a Shared,
    /// The space giving versions.
    pub(crate) space: &'a Space,
    /// The file's own objects' origin.
    pub(crate) origin: &'a Arc<super::keys::Origin>,
    /// The versions given, held from the sweep until the sync's manifest.
    pub(crate) versions: &'a mut Vec<u64>,
}

impl Putting<'_> {
    /// Puts a node of `level` naming `refs`, and the ref it is.
    fn node(&mut self, level: u8, refs: &[Option<Ref>]) -> Result<Ref> {
        let r = Ref { origin: Arc::clone(self.origin), ver: self.space.allocate()? };
        put_new(self.shared, &r.key(Kind::Root, 0), &frame(Framed::Root, &encode_node(level, refs)))?;
        self.versions.push(r.ver);
        Ok(r)
    }
}

/// The refs from `first` to `end` of the level below, its `below` refs, or
/// the leaves `above` gives if it is the leaves'.
fn children(above: &Above<'_>, (first, end): (u64, u64), below: Option<&Refs>) -> Refs {
    let of = |i: u64| match below {
        Some(b) => usize::try_from(i).ok().and_then(|n| b.get(n)).cloned().flatten(),
        None => (above.leaf)(i),
    };
    (first..end).map(of).collect()
}

/// The nodes and root above the leaves `above` gives, put by `putting`. A
/// file of no more than `INLINE_LEAVES` leaves has none. Each level puts
/// again the nodes above those put of the level below, its last if its
/// count changed, and any it lacked, and keeps the rest of `old`.
///
/// # Errors
///
/// As a put fails, or the space gives no version.
pub(crate) fn put_above(putting: &mut Putting<'_>, above: &Above<'_>, old: &[Refs]) -> Result<(Option<Ref>, Vec<Refs>)> {
    if above.count <= u64::try_from(INLINE_LEAVES).unwrap_or(u64::MAX) {
        return Ok((None, Vec::new()));
    }
    let (mut count, mut was, mut touched) = (above.count, above.was, above.touched.clone());
    let mut nodes: Vec<Refs> = Vec::new();
    for level in 1..height(above.count) {
        let parents = count.div_ceil(NODE_REFS);
        let kept = old.get(usize::from(level).saturating_sub(1)).map_or(&[][..], Vec::as_slice);
        let mut refs: Refs = (0..parents).map(|i| usize::try_from(i).ok().and_then(|n| kept.get(n)).cloned().flatten()).collect();
        let had = u64::try_from(kept.len()).unwrap_or(u64::MAX);
        let mut again: BTreeSet<u64> = touched.iter().map(|c| c.checked_div(NODE_REFS).unwrap_or(0)).collect();
        again.extend(had.min(parents)..parents);
        if was != count {
            again.insert(parents.saturating_sub(1));
        }
        for (p, slot) in refs.iter_mut().enumerate() {
            let p = u64::try_from(p).unwrap_or(u64::MAX);
            if again.contains(&p) {
                let first = p.saturating_mul(NODE_REFS);
                *slot = Some(putting.node(level, &children(above, (first, first.saturating_add(NODE_REFS).min(count)), nodes.last()))?);
            }
        }
        (count, was, touched) = (parents, had, again);
        nodes.push(refs);
    }
    let root = putting.node(height(above.count), &children(above, (0, count), nodes.last()))?;
    Ok((Some(root), nodes))
}

// Unit tests of nodes and the levels of a root (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::store::keys::Origin;

    /// Verifies: [DESIGN] RULES.md D1631. A node reads back as written,
    /// with its level, and one of no level or past the most is refused with
    /// -916. A root is of one level to 1,024 leaves, two to 2^20 and three
    /// to 2^30, so a file of 1 PiB, 2^24 leaves, has three.
    #[test]
    fn nodes_read_back_and_roots_take_the_levels_they_need() {
        let origin = Arc::new(Origin { space: "s".into(), file: 1 });
        let refs = vec![Some(Ref { origin, ver: 9 }), None];
        assert_eq!(decode_node(&encode_node(2, &refs)).unwrap(), (2, refs.clone()));
        for level in [0, MAX_LEVELS + 1] {
            assert_eq!(decode_node(&encode_node(level, &refs)).err().map(|e| e.code), Some(crate::error::Code::Corrupt));
        }
        let heights: Vec<u8> =
            [1, 1 << 10_u32, (1 << 10_u32) + 1, 1 << 20_u32, (1 << 20_u32) + 1, 1 << 24_u32, u64::MAX].into_iter().map(height).collect();
        assert_eq!(heights, [1, 1, 2, 2, 3, 3, MAX_LEVELS]);
    }
}
