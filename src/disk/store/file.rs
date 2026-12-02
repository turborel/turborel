//! \[DESIGN\] A file of a store's file system (RULES.md D1532, D1535). It
//! holds its synced tree, the leaves its last sync named, and what was
//! written since. A chunk written is held whole in memory until it is put
//! as a new object, at the next sync or sooner, once what the file
//! system holds unsynced passes the cache's bound. A chunk put but not yet
//! named by a synced tree is `written`. A read finds a chunk's present
//! bytes in that order, unsynced, being put, written, then the synced
//! tree, and a chunk of none of them reads as zeros. A file cut short
//! names nothing past its cut until it is synced again.
//!
//! The file's lock is held only to look up or change these maps, never
//! across a fetch or put, so readers of one file fetch at once.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::keys::Origin;
use super::manifest::{FileEntry, Leaves};
use super::nodes::Tree;
use super::tree::{CHUNK_BYTES, Ref, Refs, chunk_of, chunk_size, leaf_of};
use super::{Shared, fetch_chunk, fetch_leaf};
use crate::error::Result;
use crate::sync::lock;

/// \[DESIGN\] What a file holds, as the module says.
pub(crate) struct FileState {
    /// Its size, as written.
    pub(crate) size: u64,
    /// The leaves its last sync named.
    pub(crate) leaves: Arc<Refs>,
    /// The root those leaves are in, for a large file.
    pub(crate) root: Option<Ref>,
    /// The nodes between the root and the leaves, by level from the first
    /// (`nodes.rs`).
    pub(crate) nodes: Vec<Refs>,
    /// Its size as of its last sync.
    pub(crate) synced_size: u64,
    /// The chunks past which nothing of the synced tree is read, once it
    /// is cut short.
    pub(crate) cut: Option<u64>,
    /// Chunks written and not yet put.
    pub(crate) dirty: BTreeMap<u64, Arc<Vec<u8>>>,
    /// Chunks a sync took to put.
    pub(crate) flying: BTreeMap<u64, Arc<Vec<u8>>>,
    /// Chunks put and not yet named by the synced tree.
    pub(crate) written: BTreeMap<u64, Ref>,
}

/// \[DESIGN\] A file of a space, shared by every handle open on it.
pub(crate) struct StoredFile {
    /// Its number in its space.
    pub(crate) id: u64,
    /// Its own objects' origin.
    pub(crate) origin: Arc<Origin>,
    /// What it holds.
    pub(crate) state: Mutex<FileState>,
    /// Held while it syncs, so its syncs run one at a time.
    pub(crate) syncing: Mutex<()>,
}

/// Where a chunk's present bytes are.
enum Source {
    /// Held here.
    Held(Arc<Vec<u8>>),
    /// In an object.
    Object(Ref),
    /// Named by a leaf of the synced tree, at its place there.
    InLeaf(u64, Ref, usize),
    /// Nowhere, so zeros.
    Zeros,
}

impl StoredFile {
    /// The file of `entry`, its tree `tree`, of `origin`.
    pub(crate) fn from_entry(origin: Arc<Origin>, entry: &FileEntry, tree: Tree) -> StoredFile {
        let root = match &entry.leaves {
            Leaves::Inline(_) => None,
            Leaves::Rooted(root) => Some(root.clone()),
        };
        let state = FileState {
            size: entry.size,
            leaves: Arc::new(tree.leaves),
            root,
            nodes: tree.nodes,
            synced_size: entry.size,
            cut: None,
            dirty: BTreeMap::new(),
            flying: BTreeMap::new(),
            written: BTreeMap::new(),
        };
        StoredFile { id: entry.id, origin, state: Mutex::new(state), syncing: Mutex::new(()) }
    }

    /// A new, empty file of number `id`, of `origin`.
    pub(crate) fn empty(origin: Arc<Origin>, id: u64) -> StoredFile {
        StoredFile::from_entry(origin, &FileEntry { id, size: 0, leaves: Leaves::Inline(Vec::new()) }, Tree::default())
    }

    /// Its state, locked.
    pub(crate) fn state(&self) -> Result<MutexGuard<'_, FileState>> {
        lock(&self.state)
    }

    /// It as its space's next manifest names it, as of its last sync.
    pub(crate) fn entry(&self) -> Result<FileEntry> {
        let st = self.state()?;
        let leaves = match &st.root {
            Some(root) => Leaves::Rooted(root.clone()),
            None => Leaves::Inline(st.leaves.to_vec()),
        };
        Ok(FileEntry { id: self.id, size: st.synced_size, leaves })
    }

    /// Where chunk `chunk`'s present bytes are.
    fn source(&self, chunk: u64) -> Result<Source> {
        let st = self.state()?;
        if let Some(held) = st.dirty.get(&chunk).or_else(|| st.flying.get(&chunk)) {
            return Ok(Source::Held(Arc::clone(held)));
        }
        if let Some(r) = st.written.get(&chunk) {
            return Ok(Source::Object(r.clone()));
        }
        if st.cut.is_some_and(|cut| chunk >= cut) {
            return Ok(Source::Zeros);
        }
        let (leaf, place) = leaf_of(chunk);
        let named = usize::try_from(leaf).ok().and_then(|n| st.leaves.get(n)).cloned().flatten();
        Ok(named.map_or(Source::Zeros, |r| Source::InLeaf(leaf, r, place)))
    }

    /// Chunk `chunk`'s present bytes, a whole chunk, none if zeros.
    pub(crate) fn chunk(&self, shared: &Shared, chunk: u64) -> Result<Option<Arc<Vec<u8>>>> {
        match self.source(chunk)? {
            Source::Held(bytes) => Ok(Some(bytes)),
            Source::Object(r) => fetch_chunk(shared, &r, chunk).map(Some),
            Source::InLeaf(leaf, r, place) => {
                let refs = fetch_leaf(shared, &r, leaf)?;
                match refs.get(place).cloned().flatten() {
                    Some(c) => fetch_chunk(shared, &c, chunk).map(Some),
                    None => Ok(None),
                }
            }
            Source::Zeros => Ok(None),
        }
    }

    /// Reads into `buf` from `offset`, up to its size, and how much.
    pub(crate) fn read_at(&self, shared: &Shared, buf: &mut [u8], offset: u64) -> Result<usize> {
        let size = self.state()?.size;
        let left = usize::try_from(size.saturating_sub(offset)).unwrap_or(usize::MAX);
        let n = buf.len().min(left);
        let mut done = 0_usize;
        while done < n {
            let (chunk, within) = chunk_of(offset.saturating_add(u64::try_from(done).unwrap_or(u64::MAX)));
            let take = n.saturating_sub(done).min(CHUNK_BYTES.saturating_sub(within));
            let into = buf.get_mut(done..done.saturating_add(take)).unwrap_or_default();
            match self.chunk(shared, chunk)? {
                Some(bytes) => into.copy_from_slice(bytes.get(within..within.saturating_add(take)).unwrap_or_default()),
                None => into.fill(0),
            }
            done = done.saturating_add(take);
        }
        Ok(n)
    }

    /// Writes `data` at `offset`, growing it as needed, and how many chunks
    /// it made unsynced that were not.
    pub(crate) fn write_at(&self, shared: &Shared, data: &[u8], offset: u64) -> Result<usize> {
        let mut dirtied = 0_usize;
        let mut done = 0_usize;
        while done < data.len() {
            let at = offset.saturating_add(u64::try_from(done).unwrap_or(u64::MAX));
            let (chunk, within) = chunk_of(at);
            let take = data.len().saturating_sub(done).min(CHUNK_BYTES.saturating_sub(within));
            let piece = data.get(done..done.saturating_add(take)).unwrap_or_default();
            if self.write_chunk(shared, chunk, (within, piece))? {
                dirtied = dirtied.saturating_add(1);
            }
            let end = at.saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
            let mut st = self.state()?;
            st.size = st.size.max(end);
            done = done.saturating_add(take);
        }
        Ok(dirtied)
    }

    /// Writes `piece` at `within` of chunk `chunk`, and whether the chunk
    /// was not held unsynced before.
    fn write_chunk(&self, shared: &Shared, chunk: u64, (within, piece): (usize, &[u8])) -> Result<bool> {
        loop {
            if self.write_held(chunk, (within, piece))? {
                return Ok(false);
            }
            // Fetched with the lock let go, then written unless another
            // writer made it unsynced meanwhile, when it is written there.
            let mut bytes = self.chunk(shared, chunk)?.map_or_else(|| vec![0; CHUNK_BYTES], |b| b.to_vec());
            bytes.resize(CHUNK_BYTES, 0);
            let mut st = self.state()?;
            if st.dirty.contains_key(&chunk) {
                continue;
            }
            bytes.get_mut(within..within.saturating_add(piece.len())).unwrap_or_default().copy_from_slice(piece);
            st.dirty.insert(chunk, Arc::new(bytes));
            return Ok(true);
        }
    }

    /// Writes `piece` into chunk `chunk` if it is held unsynced, and
    /// whether it was.
    fn write_held(&self, chunk: u64, (within, piece): (usize, &[u8])) -> Result<bool> {
        let mut st = self.state()?;
        let Some(held) = st.dirty.get_mut(&chunk) else { return Ok(false) };
        Arc::make_mut(held).get_mut(within..within.saturating_add(piece.len())).unwrap_or_default().copy_from_slice(piece);
        Ok(true)
    }

    /// Makes it `size` bytes. What lay past a cut reads as zeros if it
    /// grows again, and the chunk it is cut within keeps its bytes before
    /// the cut alone. How many chunks it made unsynced, and how many
    /// unsynced it let go.
    pub(crate) fn set_size(&self, shared: &Shared, size: u64) -> Result<(usize, usize)> {
        let (chunk, within) = chunk_of(size);
        let keep = if within == 0 { chunk } else { chunk.saturating_add(1) };
        let shrinks = size < self.state()?.size;
        let mut made = 0_usize;
        if within > 0 && shrinks {
            let zeros = vec![0; CHUNK_BYTES.saturating_sub(within)];
            made = usize::from(self.write_chunk(shared, chunk, (within, &zeros))?);
        }
        let mut st = self.state()?;
        let before = st.dirty.len();
        st.dirty.retain(|c, _| *c < keep);
        st.written.retain(|c, _| *c < keep);
        let synced_chunks = st.synced_size.div_ceil(chunk_size());
        if keep < synced_chunks || st.cut.is_some() {
            st.cut = Some(st.cut.map_or(keep, |cut| cut.min(keep)));
        }
        st.size = size;
        Ok((made, before.saturating_sub(st.dirty.len())))
    }
}
