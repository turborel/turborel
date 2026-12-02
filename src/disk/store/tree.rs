//! \[DESIGN\] A file's bytes in a store, as a tree of immutable objects
//! (RULES.md D1532). A file is cut into chunks of `CHUNK_BYTES`, each an
//! object of its own. A leaf names the objects of `LEAF_CHUNKS` chunks in
//! a row, and the file's entry in its space's manifest names its leaves,
//! inline for a file of at most `INLINE_LEAVES` leaves and through a root
//! object for a larger one, with levels of nodes between for a file of
//! many (`nodes.rs`, RULES.md D1631). A chunk or leaf never written is named by
//! nothing and reads as zeros.
//!
//! An object is named by its origin, the space and file it was written
//! for, and its version (`keys.rs`). A copy's tree names its parent's
//! objects wherever it has not written its own (RULES.md D1540), so every
//! list of names carries a table of the origins it uses.
//!
//! ```text
//! table:  origins u32, each space (str), file u64
//! list:   refs u32, each origin u32 (NONE for none), version u64
//! leaf:   table, list        (a Leaf object, `frame.rs`)
//! root:   level u8, table, list   (a Root object, `nodes.rs`)
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use super::keys::{Kind, Origin};
use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;

/// \[DESIGN\] The bytes of a chunk, 64 KiB, as a backup's chunk is
/// (`backup::CHUNK_BYTES`, RULES.md D160). It is a few pages of the data
/// file, so a write of a page puts few bytes it did not change, and a
/// file's tree stays a small fraction of the file.
pub const CHUNK_BYTES: usize = crate::backup::CHUNK_BYTES;
/// \[DESIGN\] The chunks a leaf names, 1,024, as many as a log segment of
/// the default size holds (`log::DEFAULT_SEGMENT_SIZE`). A segment's tree
/// is then one leaf, and a commit puts one chunk, one leaf and a manifest.
pub const LEAF_CHUNKS: u64 = 1 << 10;
/// \[DESIGN\] The most leaves a manifest names inline, 16, the leaves of a
/// file of `db::CHECKPOINT_BYTES`, the most a side file gathers before a
/// checkpoint is due. A file past it, the data file of a large database,
/// is named through a root, so its leaves are not put again with each
/// manifest.
pub const INLINE_LEAVES: usize = 16;
/// The origin a ref of no object is written with.
const NONE: u32 = u32::MAX;

/// \[DESIGN\] An object of a file's tree, by its origin and version.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Ref {
    /// The space and file it was written for.
    pub(crate) origin: Arc<Origin>,
    /// Its version.
    pub(crate) ver: u64,
}

impl Ref {
    /// The name of it, of `kind`, at `index`.
    pub(super) fn key(&self, kind: Kind, index: u64) -> String {
        self.origin.key(kind, index, self.ver)
    }
}

/// \[DESIGN\] A list of refs, one a chunk or leaf, none where nothing was
/// written.
pub(crate) type Refs = Vec<Option<Ref>>;

/// The origins a list of names uses, as it is written.
#[derive(Default)]
pub(crate) struct Table {
    origins: Vec<Arc<Origin>>,
    index: HashMap<Arc<Origin>, u32>,
}

impl Table {
    /// The number of `origin` in it, added if new.
    pub(crate) fn add(&mut self, origin: &Arc<Origin>) -> u32 {
        if let Some(n) = self.index.get(origin) {
            return *n;
        }
        let n = count_of(self.origins.len());
        self.origins.push(Arc::clone(origin));
        self.index.insert(Arc::clone(origin), n);
        n
    }

    /// Adds the origins of `refs`.
    pub(crate) fn add_all(&mut self, refs: &[Option<Ref>]) {
        for r in refs.iter().flatten() {
            self.add(&r.origin);
        }
    }

    /// Writes it.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        out.put_u32(count_of(self.origins.len()));
        for origin in &self.origins {
            out.put_str(&origin.space);
            out.put_u64(origin.file);
        }
    }

    /// Writes `refs`, whose origins are in it.
    pub(crate) fn put_refs(&mut self, out: &mut Vec<u8>, refs: &[Option<Ref>]) {
        out.put_u32(count_of(refs.len()));
        for r in refs {
            if let Some(r) = r {
                let n = self.add(&r.origin);
                out.put_u32(n);
                out.put_u64(r.ver);
            } else {
                out.put_u32(NONE);
                out.put_u64(0);
            }
        }
    }
}

/// The origins a table read gives.
pub(crate) fn get_table(r: &mut Reader<'_>) -> Result<Vec<Arc<Origin>>> {
    (0..r.u32()?).map(|_| Ok(Arc::new(Origin { space: r.str()?, file: r.u64()? }))).collect()
}

/// The refs a list read gives, of `origins`.
pub(crate) fn get_refs(r: &mut Reader<'_>, origins: &[Arc<Origin>]) -> Result<Refs> {
    let count = r.u32()?;
    let mut refs = Vec::new();
    for _ in 0..count {
        let (n, ver) = (r.u32()?, r.u64()?);
        if n == NONE {
            refs.push(None);
            continue;
        }
        let origin = usize::try_from(n).ok().and_then(|i| origins.get(i)).ok_or_else(|| r.corrupt("a ref names no origin"))?;
        refs.push(Some(Ref { origin: Arc::clone(origin), ver }));
    }
    Ok(refs)
}

/// A leaf's or root's body, its table and then `refs`.
pub(crate) fn encode_refs(refs: &[Option<Ref>]) -> Vec<u8> {
    let mut table = Table::default();
    table.add_all(refs);
    let mut out = Vec::new();
    table.put(&mut out);
    table.put_refs(&mut out, refs);
    out
}

/// The refs a leaf's or root's body `body` names.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed.
pub(crate) fn decode_refs(body: &[u8]) -> Result<Refs> {
    let mut r = Reader::new(body, "a store's list of objects");
    let origins = get_table(&mut r)?;
    let refs = get_refs(&mut r, &origins)?;
    r.finish()?;
    Ok(refs)
}

/// The chunk at byte `offset`, and where within it the offset is.
pub(crate) fn chunk_of(offset: u64) -> (u64, usize) {
    let size = chunk_size();
    let within = usize::try_from(offset.checked_rem(size).unwrap_or(0)).unwrap_or(0);
    (offset.checked_div(size).unwrap_or(0), within)
}

/// The bytes of a chunk, as a `u64`.
pub(crate) fn chunk_size() -> u64 {
    u64::try_from(CHUNK_BYTES).unwrap_or(u64::MAX)
}

/// The chunks a file of `size` bytes holds, the last perhaps in part.
pub(crate) fn chunks_in(size: u64) -> u64 {
    size.div_ceil(chunk_size())
}

/// The leaf chunk `chunk` is named in, and its place there.
pub(crate) fn leaf_of(chunk: u64) -> (u64, usize) {
    let place = usize::try_from(chunk.checked_rem(LEAF_CHUNKS).unwrap_or(0)).unwrap_or(0);
    (chunk.checked_div(LEAF_CHUNKS).unwrap_or(0), place)
}

// Unit tests of the tree's lists and arithmetic (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1532, D1540. A list of refs reads back
    /// as written, refs of two origins, a parent's and a copy's, and refs
    /// of none among them; a ref naming no origin is refused with -916.
    #[test]
    fn lists_of_refs_read_back_as_written() {
        let parent = Arc::new(Origin { space: "p".into(), file: 3 });
        let copy = Arc::new(Origin { space: "c".into(), file: 3 });
        let refs = vec![Some(Ref { origin: Arc::clone(&parent), ver: 7 }), None, Some(Ref { origin: copy, ver: 9 })];
        assert_eq!(decode_refs(&encode_refs(&refs)).unwrap(), refs);
        let mut bad = Vec::new();
        bad.put_u32(0);
        bad.put_u32(1);
        bad.put_u32(5);
        bad.put_u64(1);
        assert_eq!(decode_refs(&bad).unwrap_err().code, crate::error::Code::Corrupt);
    }

    /// Verifies: [DESIGN] RULES.md D1532. Offsets fall in chunks, chunks in
    /// leaves, and a size counts its last chunk in part.
    #[test]
    fn offsets_fall_in_chunks_and_leaves() {
        let chunk = chunk_size();
        assert_eq!(chunk_of(chunk + 5), (1, 5));
        assert_eq!(leaf_of(LEAF_CHUNKS + 2), (1, 2));
        assert_eq!((chunks_in(0), chunks_in(1), chunks_in(chunk), chunks_in(chunk + 1)), (0, 1, 1, 2));
    }
}
