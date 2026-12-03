//! \[DESIGN\] The INMEMORY NEIGHBOR GRAPH of vector_standard
//! (§10.1, §10.2). HNSW's layers (Malkov and Yashunin, §4) are held in the
//! arrays of `nodes.rs`, and a node is a dense `u32`. A node's vector is
//! its full `f32`s, or a code once the index's quantizer is trained.
//! Beside it is the squared norm of the vector a search reads, its code's
//! decoded if it keeps a code. A metric measured by norms so sums only
//! `q·v` a hop.
//!
//! A node is an entry, a (vector, row) pair, and it is counted. Inserted
//! again it counts one more, and removed it counts one less. At none it is
//! a tombstone. A tombstone is still a waypoint of searches but never a
//! result, until maintenance unlinks it.
//!
//! \[DESIGN\] (RULES.md D1567) Its words change beside readers. Writers
//! share the graph's lock and change it in place, an append under the
//! lock of the vector hashes (`hashes`), which one append at a time
//! holds, and a list under its node's lock (`stripe.rs`). The graph's
//! write lock is taken only to widen its arrays, to set a new top layer
//! and entry, and to swap a graph in. So the count of changes is atomic
//! too, and a copy of the graph reads it before its words.

use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, MutexGuard};

use super::measure::Codec;
use super::nodes::{Fields, Links, Nodes, Words};
use crate::hash::xxhash::{Xxh3Map, xxh3_64_words};
use crate::sync::lock_builtin;
use crate::vector::kernels::squared_norm;

/// No node, as an empty graph's entry or a node with no upper layers.
pub const NONE: u32 = u32::MAX;

/// A node's place in the per-node arrays.
#[inline]
pub fn slot(id: u32) -> usize {
    usize::try_from(id).unwrap_or(usize::MAX)
}

/// \[DESIGN\] The nodes, and the upper blocks, a graph's first arrays have
/// room for. Each widening doubles them, so the copies a graph of n nodes
/// makes come to fewer than n nodes in all. 64 nodes of M0 = 32 is about
/// 8 KiB, so an empty index holds little. A node holds an upper block for
/// about one node in M - 1, so as many blocks as nodes are enough for any
/// M until the first widening.
const FIRST_ROOM: usize = 64;

/// \[DESIGN\] (RULES.md D2753) The nodes by their vector's hash, and by
/// their row and hash. A vector's rows are the chain of its hash, each
/// node naming the one appended before it of the same hash (`of_hash`).
/// A row's entry is found by its row and hash alone, so finding it reads
/// no node of another row however many rows share the vector (`of_row`).
#[derive(Clone, Default)]
pub struct Hashes {
    /// The last node appended of each vector hash.
    first: Xxh3Map<u64, u32>,
    /// The last node appended of each row and vector hash, by `row_key`.
    placed: Xxh3Map<u64, u32>,
    /// The node appended before each node of its `row_key`, of the few
    /// keys two nodes share, as two vectors of one row of the same hash.
    earlier: Xxh3Map<u32, u32>,
}

/// The key of a row and a vector hash in `Hashes::placed`.
fn row_key(row: u64, hash: u64) -> u64 {
    xxh3_64_words(&[row, hash], 0)
}

/// The graph.
pub struct Graph {
    /// The dimensions of each vector.
    pub dims: usize,
    /// M, the most neighbours a node keeps on an upper layer.
    pub m: usize,
    /// M0, the most it keeps on layer 0.
    pub m0: usize,
    /// Its codec, once its vectors are coded.
    codec: Option<Arc<dyn Codec>>,
    /// Its nodes.
    nodes: Arc<Nodes>,
    /// The first node of each vector hash. Its lock is held by one append
    /// or change of a count at a time.
    by_hash: Mutex<Hashes>,
    /// The node searches start from, on the top layer; `NONE` if empty.
    entry: AtomicU32,
    /// The top layer.
    top: AtomicU8,
    /// Nodes with a count.
    live: AtomicUsize,
    /// Tombstones.
    dead: AtomicUsize,
    /// \[DESIGN\] Its epoch. A graph that maintenance swaps in, its nodes
    /// renumbered or its store coded, has the next one. So a search or a
    /// change read in an older epoch starts again (`view`).
    pub epoch: u64,
    /// Its count of changes. Maintenance works on a copy and swaps it in
    /// only if no change came meanwhile.
    changes: AtomicU64,
}

impl Clone for Graph {
    /// A copy of every node and list. A change beside it may be copied in
    /// part, so a copy for maintenance takes the count of changes first
    /// (`changes`), which that change moves on once it is done.
    fn clone(&self) -> Graph {
        self.copied_with(&self.hashes())
    }
}

impl Graph {
    /// A copy of every node and list, as `clone` makes, with `hashes`, the
    /// graph's, already held. So a caller that holds them keeps any node
    /// from being appended as it copies.
    pub fn copied_with(&self, hashes: &Hashes) -> Graph {
        let nodes = self.nodes.copied(self.nodes.capacity(), self.code_bytes().unwrap_or(0));
        Graph {
            dims: self.dims,
            m: self.m,
            m0: self.m0,
            codec: self.codec.clone(),
            nodes: Arc::new(nodes),
            by_hash: Mutex::new(hashes.clone()),
            entry: AtomicU32::new(self.entry()),
            top: AtomicU8::new(self.top()),
            live: AtomicUsize::new(self.live()),
            dead: AtomicUsize::new(self.dead()),
            epoch: self.epoch,
            changes: AtomicU64::new(self.changes()),
        }
    }

    /// An empty graph of vectors of `dims`, M `m`, M0 `m0`, coded by
    /// `codec` if given.
    pub fn new(dims: usize, (m, m0): (usize, usize), codec: Option<Arc<dyn Codec>>) -> Graph {
        let code_bytes = codec.as_ref().map_or(0, |c| c.code_bytes());
        Graph {
            dims,
            m,
            m0,
            codec,
            nodes: Arc::new(Nodes::new(dims, (m0, m), code_bytes, (FIRST_ROOM, FIRST_ROOM))),
            by_hash: Mutex::new(Hashes::default()),
            entry: AtomicU32::new(NONE),
            top: AtomicU8::new(0),
            live: AtomicUsize::new(0),
            dead: AtomicUsize::new(0),
            epoch: 0,
            changes: AtomicU64::new(0),
        }
    }

    /// The most neighbours a node keeps on `level`, M0 on layer 0 and M
    /// above.
    pub fn most(&self, level: u8) -> usize {
        if level == 0 { self.m0 } else { self.m }
    }

    /// Its codec, if it keeps codes.
    pub fn codec(&self) -> Option<&Arc<dyn Codec>> {
        self.codec.as_ref()
    }

    /// Its nodes' arrays, which a search reads with no lock.
    pub fn nodes(&self) -> &Arc<Nodes> {
        &self.nodes
    }

    /// Its nodes, tombstones included.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// The node searches start from; `NONE` if empty.
    pub fn entry(&self) -> u32 {
        self.entry.load(Acquire)
    }

    /// The top layer.
    pub fn top(&self) -> u8 {
        self.top.load(Acquire)
    }

    /// Makes node `entry` of top layer `top` the entry, as it tops the
    /// others or is the first.
    pub fn set_entry(&self, entry: u32, top: u8) {
        self.top.store(top, Release);
        self.entry.store(entry, Release);
    }

    /// Its nodes with a count.
    pub fn live(&self) -> usize {
        self.live.load(Relaxed)
    }

    /// Its tombstones.
    pub fn dead(&self) -> usize {
        self.dead.load(Relaxed)
    }

    /// Its count of changes.
    pub fn changes(&self) -> u64 {
        self.changes.load(Acquire)
    }

    /// Sets its count of changes, as a graph swapped in starts from the
    /// one it replaces.
    pub fn set_changes(&self, changes: u64) {
        self.changes.store(changes, Release);
    }

    /// Counts a change, once it is made.
    pub fn changed(&self) {
        self.changes.fetch_add(1, AcqRel);
    }

    /// The bytes a node of top layer `level` takes, near enough, for its
    /// reservation of the memory budget.
    pub fn node_bytes(&self, level: u8) -> usize {
        let vector = match &self.codec {
            None => self.dims.saturating_mul(F32_BYTES),
            Some(codec) => codec.code_bytes(),
        };
        let lists = self.m0.saturating_add(1).saturating_add(self.m.saturating_add(1).saturating_mul(usize::from(level)));
        vector.saturating_add(lists.saturating_mul(ID_BYTES)).saturating_add(NODE_OVERHEAD)
    }

    /// Node `id`'s vector, as its own floats or its code decoded, in `buf`,
    /// which holds `dims` floats.
    pub fn vector<'a>(&self, id: u32, buf: &'a mut [f32]) -> &'a [f32] {
        if !self.nodes.floats(id, buf)
            && let Some(codec) = &self.codec
        {
            let mut code = Vec::with_capacity(codec.code_bytes());
            self.nodes.extend_code(id, &mut code);
            codec.decode(&code, buf);
        }
        buf.get(..self.dims).unwrap_or_default()
    }

    /// Node `id`'s vector's squared norm.
    #[cfg(test)]
    pub fn norm(&self, id: u32) -> f32 {
        self.nodes.norm(id)
    }

    /// Keeps its vectors as codes of `codec`, `encoded` holding each node's
    /// in turn, their norms worked out again.
    pub fn recode(&mut self, codec: Arc<dyn Codec>, encoded: &[u8]) {
        let bytes = codec.code_bytes();
        let nodes = self.nodes.copied(self.nodes.capacity(), bytes);
        let mut buf = vec![0.0_f32; self.dims];
        for (id, code) in (0..u32::try_from(self.len()).unwrap_or(NONE)).zip(encoded.chunks_exact(bytes.max(1))) {
            nodes.set_code(id, code);
            codec.decode(code, &mut buf);
            nodes.set_norm(id, squared_norm(&buf));
        }
        self.nodes.retire();
        self.nodes = Arc::new(nodes);
        self.codec = Some(codec);
    }

    /// The bytes of each code, if the store is coded.
    pub fn code_bytes(&self) -> Option<usize> {
        self.codec.as_ref().map(|c| c.code_bytes())
    }

    /// Node `id`'s code, if the store is coded.
    pub fn code(&self, id: u32) -> Option<Vec<u8>> {
        let bytes = self.code_bytes()?;
        let mut code = Vec::with_capacity(bytes);
        self.nodes.extend_code(id, &mut code);
        Some(code)
    }

    /// Node `id`'s row.
    #[inline]
    pub fn row(&self, id: u32) -> u64 {
        self.nodes.row(id)
    }

    /// Node `id`'s count of inserts not removed.
    pub fn count_of(&self, id: u32) -> u32 {
        self.nodes.count(id)
    }

    /// Node `id`'s top layer, none past the graph.
    pub fn level(&self, id: u32) -> Option<u8> {
        self.nodes.level(id)
    }

    /// Node `id`'s vector hash.
    pub fn hash(&self, id: u32) -> u64 {
        self.nodes.hash(id)
    }

    /// Each node's top layer, in id order.
    pub fn levels(&self) -> Vec<u8> {
        (0..u32::try_from(self.len()).unwrap_or(NONE)).map(|id| self.level(id).unwrap_or(0)).collect()
    }

    /// Node `id`'s neighbours on `level`.
    #[inline]
    pub fn links(&self, id: u32, level: u8) -> Links<'_> {
        self.nodes.links(id, level)
    }

    /// How many of node `id`'s first neighbours on `level` the heuristic
    /// kept, the rest being those it set aside, if known.
    pub fn kept(&self, id: u32, level: u8) -> Option<usize> {
        self.nodes.kept(id, level)
    }

    /// Makes node `id`'s neighbours on `level` `ids`, at most the layer's
    /// most; ids past it are dropped. A writer beside others holds the
    /// node's lock.
    pub fn set_links(&self, id: u32, level: u8, ids: &[u32]) {
        self.set_links_kept(id, level, ids, None);
    }

    /// `set_links`, the first `kept` of `ids` those the heuristic kept,
    /// if known.
    pub fn set_links_kept(&self, id: u32, level: u8, ids: &[u32], kept: Option<usize>) {
        self.nodes.set_links((id, level), ids, kept);
    }

    /// Adds `new` to node `id`'s neighbours on `level`, if it has room.
    /// Gives whether it had. A writer beside others holds the node's lock.
    pub fn push_link(&self, id: u32, level: u8, new: u32) -> bool {
        self.nodes.push_link((id, level), new)
    }

    /// How many of layer 0's lists hold node `id`.
    pub fn incoming(&self, id: u32) -> u32 {
        self.nodes.incoming(id)
    }

    /// Counts again how many of layer 0's lists hold each node, as when
    /// an image is read, whose lists name nodes not yet added.
    pub fn recount(&self) {
        self.nodes.recount();
    }

    /// Whether a node of top layer `level` has room in its arrays.
    pub fn room(&self, level: u8) -> bool {
        self.nodes.room(level)
    }

    /// Puts larger arrays in place of its own, of twice the room, the old
    /// ones retired. It is done under the graph's write lock, or on a
    /// graph nothing else sees.
    pub fn widen(&mut self, level: u8) {
        let (cap, upper) = self.nodes.capacity();
        let cap = cap.saturating_mul(2).max(FIRST_ROOM);
        let upper = upper.saturating_mul(2).max(upper.saturating_add(usize::from(level)));
        let nodes = self.nodes.copied((cap, upper), self.code_bytes().unwrap_or(0));
        self.nodes.retire();
        self.nodes = Arc::new(nodes);
    }

    /// The vector hashes, held by one append or change of a count at a
    /// time. No plug-in is called under it.
    pub fn hashes(&self) -> MutexGuard<'_, Hashes> {
        lock_builtin(&self.by_hash)
    }

    /// Adds a node of `row`, its vector `vector` of hash `hash`, counted
    /// `count`, up to layer `level`, with no neighbours yet, widening its
    /// arrays if they are full. It is the graph nothing else sees, so it
    /// codes the vector itself. Gives its id.
    pub fn push(&mut self, (row, hash, count): (u64, u64, u32), level: u8, vector: &[f32]) -> u32 {
        match self.codec.clone() {
            None => self.push_words((row, hash, count), level, (Words::Floats(vector), squared_norm(vector))),
            Some(codec) => {
                let mut code = vec![0_u8; codec.code_bytes()];
                codec.encode(vector, &mut code);
                self.push_code((row, hash, count), level, &code)
            }
        }
    }

    /// Adds a node whose code is `code`, as `push` does, for an image read.
    pub fn push_code(&mut self, (row, hash, count): (u64, u64, u32), level: u8, code: &[u8]) -> u32 {
        let mut buf = vec![0.0_f32; self.dims];
        if let Some(codec) = &self.codec {
            codec.decode(code, &mut buf);
        }
        self.push_words((row, hash, count), level, (Words::Code(code), squared_norm(&buf)))
    }

    /// `push` of the words of a vector and its norm.
    fn push_words(&mut self, entry: (u64, u64, u32), level: u8, (vector, norm): (Words<'_>, f32)) -> u32 {
        if !self.room(level) {
            self.widen(level);
        }
        let mut hashes = std::mem::take(&mut *self.hashes());
        let id = self.append(&mut hashes, (entry, level), (vector, norm)).unwrap_or(NONE);
        *self.hashes() = hashes;
        id
    }

    /// Adds a node of `entry`, a row, vector hash and count, up to layer
    /// `level`, its vector's words and their norm `vector`, if its arrays
    /// have room; its id. `hashes` is the graph's, held, so one append runs
    /// at a time. The first node is the entry at once, as it has no
    /// neighbours to wait for.
    pub fn append(&self, hashes: &mut Hashes, (entry, level): ((u64, u64, u32), u8), (vector, norm): (Words<'_>, f32)) -> Option<u32> {
        if !self.room(level) {
            return None;
        }
        let (row, hash, count) = entry;
        let same = hashes.first.get(&hash).copied().unwrap_or(NONE);
        let blocks = self.nodes.take_blocks(level);
        let id = self.nodes.append(&Fields { entry, level, vector, norm, same }, blocks)?;
        hashes.first.insert(hash, id);
        if let Some(before) = hashes.placed.insert(row_key(row, hash), id) {
            hashes.earlier.insert(id, before);
        }
        step(if count > 0 { &self.live } else { &self.dead }, true);
        if self.entry() == NONE {
            self.set_entry(id, level);
        }
        Some(id)
    }

    /// The nodes of vector hash `hash`, most recent first, of `hashes`, the
    /// graph's.
    pub fn of_hash<'a>(&'a self, hashes: &Hashes, hash: u64) -> impl Iterator<Item = u32> + 'a {
        let mut next = hashes.first.get(&hash).copied().unwrap_or(NONE);
        std::iter::from_fn(move || {
            let id = next;
            (slot(id) < self.len()).then(|| {
                next = self.nodes.same(id);
                id
            })
        })
    }

    /// Whether node `id` holds `vector`. Full vectors are compared exactly.
    /// Codes are matched by the hash alone, as their vectors are not kept.
    pub fn holds(&self, id: u32, vector: &[f32]) -> bool {
        if self.codec.is_some() {
            return true;
        }
        let mut buf = Vec::with_capacity(self.dims);
        self.nodes.extend_floats(id, &mut buf);
        buf.len() == vector.len() && buf.iter().zip(vector).all(|(a, b)| a.to_bits() == b.to_bits())
    }

    /// The nodes of `row` whose vector is of hash `hash`, most recent
    /// first, of `hashes`, the graph's. They are read by the row and hash,
    /// not along the hash's chain, so they cost as much however many rows
    /// share the vector.
    pub fn of_row<'a>(&'a self, hashes: &'a Hashes, (hash, row): (u64, u64)) -> impl Iterator<Item = u32> + 'a {
        let mut next = hashes.placed.get(&row_key(row, hash)).copied().unwrap_or(NONE);
        std::iter::from_fn(move || {
            let id = next;
            (slot(id) < self.len()).then(|| {
                next = hashes.earlier.get(&id).copied().unwrap_or(NONE);
                id
            })
        })
        .inspect(|_| crate::index::visited(1))
        .filter(move |id| self.row(*id) == row)
    }

    /// The node of `row` holding `vector`, of hash `hash`, if any, found in
    /// `hashes`, the graph's.
    pub fn find_in(&self, hashes: &Hashes, (hash, row): (u64, u64), vector: &[f32]) -> Option<u32> {
        self.of_row(hashes, (hash, row)).find(|id| self.holds(*id, vector))
    }

    /// `find_in`, the hashes taken for it.
    pub fn find(&self, hash: u64, row: u64, vector: &[f32]) -> Option<u32> {
        self.find_in(&self.hashes(), (hash, row), vector)
    }

    /// Changes node `id`'s count by one, up if `up` and else down. The
    /// graph's hashes are held, or nothing else sees it.
    pub fn count(&self, id: u32, up: bool) -> Option<()> {
        let (before, after) = self.nodes.recount_one(id, up)?;
        if before == 0 {
            step(&self.dead, false);
            step(&self.live, true);
        } else if after == 0 {
            step(&self.live, false);
            step(&self.dead, true);
        }
        Some(())
    }

    /// Whether node `id` is live, not a tombstone.
    #[inline]
    pub fn is_live(&self, id: u32) -> bool {
        self.nodes.count(id) > 0
    }
}

/// Counts one more in `counter` if `up`, else one fewer, never past its
/// bounds.
fn step(counter: &AtomicUsize, up: bool) {
    let mut n = counter.load(Relaxed);
    loop {
        let next = if up { n.saturating_add(1) } else { n.saturating_sub(1) };
        match counter.compare_exchange_weak(n, next, Relaxed, Relaxed) {
            Ok(_) => return,
            Err(now) => n = now,
        }
    }
}

/// The bytes of an `f32`.
pub const F32_BYTES: usize = 4;
/// The bytes of a node id.
const ID_BYTES: usize = 4;
/// \[DESIGN\] A node's bytes besides its vector and lists. They are its
/// row, count, layer, hash, upper block, hash chain and incoming count, 33
/// bytes, and its share of each of the two maps of `Hashes` it is in, 19
/// bytes each. A map's entry is a key of 8 bytes and a node of 4, laid out
/// in 16, with a control byte, at seven entries in eight slots.
const NODE_OVERHEAD: usize = 71;
