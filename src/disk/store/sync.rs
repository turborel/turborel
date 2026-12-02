//! \[DESIGN\] How a file of a store's file system is made durable
//! (RULES.md D1533). Its unsynced chunks are put, each a new object, then
//! each leaf they fall in, then, for a large file, its root, and last its
//! space's manifest. The manifest is the commit point. A crash before it
//! leaves the space as its last manifest named it, the objects put since
//! named by nothing, and a sweep removes them (RULES.md D1541). So a sync
//! returns once all it covers is in the store, and a commit whose log
//! record it covers is then durable.
//!
//! Every object a sync puts is held from the sweep from the moment its
//! version is given until a manifest names it (`Space::allocate`).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::cache::{Cached, Place};
use super::file::StoredFile;
use super::frame::{Framed, frame};
use super::keys::Kind;
use super::space::Space;
use super::tree::{INLINE_LEAVES, LEAF_CHUNKS, Ref, Refs, chunk_size, chunks_in, encode_refs};
use super::{Shared, fetch_leaf, put_new};
use crate::error::Result;
use crate::sync::lock;

/// What names chunk `chunk` of the leaf from `first`, as a sync rebuilds
/// it. That is the chunk written, or nothing past the cut, or what the
/// leaf before it, `base`, named.
fn named(chunk: u64, first: u64, (written, cut): (&BTreeMap<u64, Ref>, Option<u64>), base: Option<&Refs>) -> Option<Ref> {
    if let Some(r) = written.get(&chunk) {
        return Some(r.clone());
    }
    if cut.is_some_and(|c| chunk >= c) {
        return None;
    }
    base.and_then(|b| b.get(usize::try_from(chunk.saturating_sub(first)).ok()?).cloned().flatten())
}

/// What a sync made of a file's tree.
struct Rebuilt {
    leaves: Refs,
    root: Option<Ref>,
    versions: Vec<u64>,
}

impl StoredFile {
    /// Puts every chunk held unsynced as an object of its own, so it is
    /// `written`, and the bytes it let go of what is held unsynced. It
    /// takes them off the cache's count under the same lock as it lets the
    /// chunks go, so whatever fails after, the count stays that of the
    /// chunks held (RULES.md D2720). The versions of objects written
    /// before that a new one replaced are let go to the sweep, as no
    /// manifest named them.
    pub(crate) fn put_dirty(&self, shared: &Shared, space: &Space) -> Result<usize> {
        let (taken, size) = {
            let mut st = self.state()?;
            let taken = std::mem::take(&mut st.dirty);
            st.flying.extend(taken.iter().map(|(c, b)| (*c, Arc::clone(b))));
            (taken, st.size)
        };
        let mut put = Vec::with_capacity(taken.len());
        for (chunk, bytes) in &taken {
            match self.put_chunk(shared, space, (*chunk, bytes), size) {
                Ok(r) => put.push((*chunk, r)),
                Err(e) => {
                    let dropped = self.unfly()?;
                    shared.cache.cleaned(dropped.saturating_mul(super::tree::CHUNK_BYTES));
                    return Err(e);
                }
            }
        }
        let mut replaced = Vec::new();
        let mut st = self.state()?;
        for (chunk, r) in put {
            st.flying.remove(&chunk);
            if let Some(old) = st.written.insert(chunk, r) {
                replaced.push(old.ver);
            }
        }
        let cleaned = taken.len().saturating_mul(super::tree::CHUNK_BYTES);
        shared.cache.cleaned(cleaned);
        drop(st);
        space.release(&replaced)?;
        Ok(cleaned)
    }

    /// Puts chunk `chunk`'s `bytes`, up to `size`, the file's, as an object,
    /// and the ref it is.
    fn put_chunk(&self, shared: &Shared, space: &Space, (chunk, bytes): (u64, &Arc<Vec<u8>>), size: u64) -> Result<Ref> {
        let r = Ref { origin: Arc::clone(&self.origin), ver: space.allocate()? };
        let start = chunk.saturating_mul(chunk_size());
        let len = usize::try_from(size.saturating_sub(start).min(chunk_size())).unwrap_or(0);
        put_new(shared, &r.key(Kind::Chunk, chunk), &frame(Framed::Chunk, bytes.get(..len).unwrap_or_default()))?;
        shared.cache.put(Place::of(&r, false, chunk), Cached::Chunk(Arc::clone(bytes)));
        Ok(r)
    }

    /// Puts back the chunks a failed put took, where nothing newer is held,
    /// and how many it dropped for a newer, each counted once too many.
    fn unfly(&self) -> Result<usize> {
        let mut st = self.state()?;
        let flying = std::mem::take(&mut st.flying);
        let mut dropped = 0_usize;
        for (chunk, bytes) in flying {
            match st.dirty.entry(chunk) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(bytes);
                }
                std::collections::btree_map::Entry::Occupied(_) => dropped = dropped.saturating_add(1),
            }
        }
        Ok(dropped)
    }

    /// Makes what was written durable, as the module says. The bytes it
    /// let go of what is held unsynced, taken off the cache's count as
    /// they went (`put_dirty`).
    pub(crate) fn sync(&self, shared: &Shared, space: &Space) -> Result<usize> {
        let _turn = lock(&self.syncing)?;
        let cleaned = self.put_dirty(shared, space)?;
        let (size, cut, written, leaves, synced_size) = {
            let st = self.state()?;
            (st.size, st.cut, st.written.clone(), Arc::clone(&st.leaves), st.synced_size)
        };
        let resized = size != synced_size;
        let rebuilt = self.rebuild(shared, space, (size, cut, resized), (&written, &leaves))?;
        {
            let mut st = self.state()?;
            st.leaves = Arc::new(rebuilt.leaves);
            st.root = rebuilt.root;
            st.synced_size = size;
            if st.cut == cut {
                st.cut = None;
            }
            for (chunk, r) in &written {
                if st.written.get(chunk) == Some(r) {
                    st.written.remove(chunk);
                }
            }
        }
        space.commit(shared)?;
        let mut versions = rebuilt.versions;
        versions.extend(written.values().map(|r| r.ver));
        space.release(&versions)?;
        Ok(cleaned)
    }

    /// The tree of a file of `size` bytes, cut at `cut`, resized since its
    /// last sync if `resized`, from `leaves` and the chunks `written`. Each
    /// leaf a written chunk, the cut or the new size falls in is put again,
    /// and the root too if the file is large.
    fn rebuild(
        &self,
        shared: &Shared,
        space: &Space,
        (size, cut, resized): (u64, Option<u64>, bool),
        (written, leaves): (&BTreeMap<u64, Ref>, &Refs),
    ) -> Result<Rebuilt> {
        let chunks = chunks_in(size);
        let count = chunks.div_ceil(LEAF_CHUNKS);
        let mut out = Rebuilt { leaves: Vec::new(), root: None, versions: Vec::new() };
        for leaf in 0..count {
            let first = leaf.saturating_mul(LEAF_CHUNKS);
            let end = first.saturating_add(LEAF_CHUNKS).min(chunks);
            let old = usize::try_from(leaf).ok().and_then(|n| leaves.get(n)).cloned().flatten();
            let touched = written.range(first..end).next().is_some() || cut.is_some_and(|c| c < end);
            if !(touched || (resized && leaf.saturating_add(1) == count)) {
                out.leaves.push(old);
                continue;
            }
            let base = old.as_ref().map(|r| fetch_leaf(shared, r, leaf)).transpose()?;
            let refs: Refs = (first..end).map(|chunk| named(chunk, first, (written, cut), base.as_deref())).collect();
            out.leaves.push(self.put_leaf(shared, space, (leaf, refs), &mut out.versions)?);
        }
        if out.leaves.len() > INLINE_LEAVES {
            let root = Ref { origin: Arc::clone(&self.origin), ver: space.allocate()? };
            put_new(shared, &root.key(Kind::Root, 0), &frame(Framed::Root, &encode_refs(&out.leaves)))?;
            out.versions.push(root.ver);
            out.root = Some(root);
        }
        Ok(out)
    }

    /// Puts leaf `leaf` of `refs`, none if it names nothing, noting its
    /// version in `versions`.
    fn put_leaf(&self, shared: &Shared, space: &Space, (leaf, refs): (u64, Refs), versions: &mut Vec<u64>) -> Result<Option<Ref>> {
        if refs.iter().all(Option::is_none) {
            return Ok(None);
        }
        let r = Ref { origin: Arc::clone(&self.origin), ver: space.allocate()? };
        put_new(shared, &r.key(Kind::Leaf, leaf), &frame(Framed::Leaf, &encode_refs(&refs)))?;
        shared.cache.put(Place::of(&r, true, leaf), Cached::Leaf(Arc::new(refs)));
        versions.push(r.ver);
        Ok(Some(r))
    }
}
