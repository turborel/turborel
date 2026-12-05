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
//! across a fetch or put, so readers of one file fetch at once. A sweep
//! may take an object once no manifest names it, so a read or copy whose
//! fetch fails where the chunk has moved since tries again where it is
//! now (RULES.md D2721). A writer
//! that fetched a chunk to copy it holds its copy only if the chunk's
//! bytes are still where it fetched them from, and a write grows the
//! file's size under the same lock as it changes the chunk, so a put sees
//! both or neither (RULES.md D2720).

use std::collections::{BTreeMap, BTreeSet};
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
    /// Chunks written since the file's last record in its space's journal
    /// (RULES.md D3592).
    pub(crate) unjournaled: BTreeSet<u64>,
    /// The least size it was cut to since that record, if it was.
    pub(crate) cut_since: Option<u64>,
    /// Its size as of that record.
    pub(crate) journaled_size: u64,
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
#[derive(Clone)]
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

impl Source {
    /// Whether it is where `other` is, the same bytes held or the same
    /// object named, so the bytes are the same too.
    fn same(&self, other: &Source) -> bool {
        match (self, other) {
            (Source::Held(a), Source::Held(b)) => Arc::ptr_eq(a, b),
            (Source::Object(a), Source::Object(b)) => a == b,
            (Source::InLeaf(leaf, a, place), Source::InLeaf(other_leaf, b, other_place)) => {
                leaf == other_leaf && a == b && place == other_place
            }
            (Source::Zeros, Source::Zeros) => true,
            (
                Source::Held(_) | Source::Object(_) | Source::InLeaf(..) | Source::Zeros,
                Source::Held(_) | Source::Object(_) | Source::InLeaf(..) | Source::Zeros,
            ) => false,
        }
    }
}

/// Where chunk `chunk`'s present bytes are in `st`.
fn source_in(st: &FileState, chunk: u64) -> Source {
    if let Some(held) = st.dirty.get(&chunk).or_else(|| st.flying.get(&chunk)) {
        return Source::Held(Arc::clone(held));
    }
    if let Some(r) = st.written.get(&chunk) {
        return Source::Object(r.clone());
    }
    if st.cut.is_some_and(|cut| chunk >= cut) {
        return Source::Zeros;
    }
    let (leaf, place) = leaf_of(chunk);
    let named = usize::try_from(leaf).ok().and_then(|n| st.leaves.get(n)).cloned().flatten();
    named.map_or(Source::Zeros, |r| Source::InLeaf(leaf, r, place))
}

/// The bytes at `source`, of chunk `chunk`, a whole chunk, none if zeros.
fn fetch(shared: &Shared, source: Source, chunk: u64) -> Result<Option<Arc<Vec<u8>>>> {
    #[cfg(feature = "test-hooks")]
    super::hooks::paused(super::hooks::Pause::Taken);
    match source {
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
            unjournaled: BTreeSet::new(),
            cut_since: None,
            journaled_size: entry.size,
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

    /// Chunk `chunk`'s present bytes, a whole chunk, none if zeros. The
    /// object its place named may be swept once a newer names the chunk,
    /// before it is fetched, so a fetch that fails where the chunk has
    /// moved since is made again where it is now (RULES.md D2721). The
    /// first try takes no turn. A later one holds the file's syncing turn,
    /// so no put moves the chunk again and it ends.
    pub(crate) fn chunk(&self, shared: &Shared, chunk: u64) -> Result<Option<Arc<Vec<u8>>>> {
        let mut turn = None;
        loop {
            let source = source_in(&*self.state()?, chunk);
            match fetch(shared, source.clone(), chunk) {
                Ok(bytes) => return Ok(bytes),
                Err(e) if !self.moved(chunk, &source)? => return Err(e),
                Err(_) => {}
            }
            if turn.is_none() {
                turn = Some(lock(&self.syncing)?);
            }
        }
    }

    /// Chunk `chunk`'s present bytes, as `chunk` gives them, by one who
    /// holds the file's syncing turn, so no put moves the chunk meanwhile
    /// and one fetch finds it.
    pub(crate) fn chunk_turned(&self, shared: &Shared, chunk: u64) -> Result<Option<Arc<Vec<u8>>>> {
        let source = source_in(&*self.state()?, chunk);
        fetch(shared, source, chunk)
    }

    /// Whether chunk `chunk` is no longer at `source`.
    fn moved(&self, chunk: u64, source: &Source) -> Result<bool> {
        Ok(!source.same(&source_in(&*self.state()?, chunk)))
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

    /// Writes `data` at `offset`, growing it as needed, and whether a chunk
    /// it made unsynced passed the cache's bound.
    pub(crate) fn write_at(&self, shared: &Shared, data: &[u8], offset: u64) -> Result<bool> {
        let mut past = false;
        let mut done = 0_usize;
        while done < data.len() {
            let at = offset.saturating_add(u64::try_from(done).unwrap_or(u64::MAX));
            let (chunk, within) = chunk_of(at);
            let take = data.len().saturating_sub(done).min(CHUNK_BYTES.saturating_sub(within));
            let piece = data.get(done..done.saturating_add(take)).unwrap_or_default();
            let end = at.saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
            past |= self.write_chunk(shared, chunk, (within, piece), end)?;
            done = done.saturating_add(take);
        }
        Ok(past)
    }

    /// Writes `piece` at `within` of chunk `chunk`, the file then at least
    /// `end` bytes, and whether it made the chunk unsynced and so passed
    /// the cache's bound (RULES.md D2720). A first try fetches with no turn
    /// held. If the chunk moved meanwhile, the file's syncing turn is
    /// taken, so no put moves it again, and each later try ends unless the
    /// file was cut meanwhile. So a writer never waits on puts it races,
    /// one after another, without end.
    fn write_chunk(&self, shared: &Shared, chunk: u64, (within, piece): (usize, &[u8]), end: u64) -> Result<bool> {
        if let Some(past) = self.try_write(shared, chunk, (within, piece), end)? {
            return Ok(past);
        }
        let _turn = lock(&self.syncing)?;
        loop {
            if let Some(past) = self.try_write(shared, chunk, (within, piece), end)? {
                return Ok(past);
            }
        }
    }

    /// One try of `write_chunk`. A chunk held unsynced is written there.
    /// Any other is fetched with the lock let go and copied, and the copy
    /// is held only if the chunk's bytes are still where they were fetched
    /// from. A fetch that fails where the chunk has moved since is tried
    /// again, as `chunk` does (RULES.md D2721). The chunk made unsynced is counted against the cache's bound
    /// under the same lock, so a put that takes it never cleans bytes not
    /// yet counted. Whether it made the chunk unsynced and passed the
    /// bound, or none if the chunk moved.
    fn try_write(&self, shared: &Shared, chunk: u64, (within, piece): (usize, &[u8]), end: u64) -> Result<Option<bool>> {
        let source = {
            let mut st = self.state()?;
            if let Some(held) = st.dirty.get_mut(&chunk) {
                Arc::make_mut(held).get_mut(within..within.saturating_add(piece.len())).unwrap_or_default().copy_from_slice(piece);
                st.size = st.size.max(end);
                st.unjournaled.insert(chunk);
                drop(st);
                #[cfg(feature = "test-hooks")]
                super::hooks::paused(super::hooks::Pause::Written);
                return Ok(Some(false));
            }
            source_in(&st, chunk)
        };
        let fetched = match fetch(shared, source.clone(), chunk) {
            Ok(fetched) => fetched,
            Err(e) => return self.moved(chunk, &source).and_then(|moved| if moved { Ok(None) } else { Err(e) }),
        };
        #[cfg(feature = "test-hooks")]
        super::hooks::paused(super::hooks::Pause::Fetched);
        let mut bytes = fetched.map_or_else(|| vec![0; CHUNK_BYTES], |b| b.to_vec());
        bytes.resize(CHUNK_BYTES, 0);
        let mut st = self.state()?;
        if !source.same(&source_in(&st, chunk)) {
            return Ok(None);
        }
        bytes.get_mut(within..within.saturating_add(piece.len())).unwrap_or_default().copy_from_slice(piece);
        st.dirty.insert(chunk, Arc::new(bytes));
        st.unjournaled.insert(chunk);
        st.size = st.size.max(end);
        let past = shared.cache.dirtied(CHUNK_BYTES);
        drop(st);
        #[cfg(feature = "test-hooks")]
        super::hooks::paused(super::hooks::Pause::Written);
        Ok(Some(past))
    }

    /// Makes it `size` bytes. What lay past a cut reads as zeros if it
    /// grows again, and the chunk it is cut within keeps its bytes before
    /// the cut alone. The unsynced chunks it lets go are taken off the
    /// cache's count under the same lock (RULES.md D2720). Whether a chunk
    /// it made unsynced passed the cache's bound.
    pub(crate) fn set_size(&self, shared: &Shared, size: u64) -> Result<bool> {
        let (chunk, within) = chunk_of(size);
        let keep = if within == 0 { chunk } else { chunk.saturating_add(1) };
        let shrinks = size < self.state()?.size;
        let mut past = false;
        if within > 0 && shrinks {
            let zeros = vec![0; CHUNK_BYTES.saturating_sub(within)];
            past = self.write_chunk(shared, chunk, (within, &zeros), size)?;
        }
        let mut st = self.state()?;
        let before = st.dirty.len();
        st.dirty.retain(|c, _| *c < keep);
        st.written.retain(|c, _| *c < keep);
        st.unjournaled.retain(|c| *c < keep);
        if shrinks {
            st.cut_since = Some(st.cut_since.map_or(size, |least| least.min(size)));
        }
        let synced_chunks = st.synced_size.div_ceil(chunk_size());
        if keep < synced_chunks || st.cut.is_some() {
            st.cut = Some(st.cut.map_or(keep, |cut| cut.min(keep)));
        }
        st.size = size;
        shared.cache.cleaned(before.saturating_sub(st.dirty.len()).saturating_mul(CHUNK_BYTES));
        Ok(past)
    }
}
