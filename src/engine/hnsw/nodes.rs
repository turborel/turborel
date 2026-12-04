//! \[DESIGN\] The nodes of an HNSW graph, in arrays reserved ahead (RULES.md
//! D1567). Each word is an atomic, so a node is appended, and a list
//! written, beside threads reading the arrays with no lock. The arrays are
//! of a fixed capacity. A graph that fills them makes a larger copy, under
//! its graph's write lock, and the copy takes their place (`Graph::widen`).
//! Readers that hold the old arrays read them as they were when copied,
//! and see they are retired.
//!
//! Layer 0's lists sit in one array of fixed slots, each a degree word and
//! M0 ids, so a hop reads one contiguous run. The upper layers are held by
//! few nodes. They sit in blocks of a degree word and M ids, found by each
//! node's first block. A list is written ids first and its degree word
//! last, with release, and read degree word first, with acquire. So a
//! reader that sees an id sees the node it names, whose words were written
//! before it was appended. A list written while it is read may be read
//! part old and part new. Every id it holds is a node's all the same, and
//! a writer that must know a list reads it under that node's lock
//! (`stripe.rs`).
//!
//! A node's full vector is written once, as it is appended, and never
//! changed. So it is kept whole in a cell of its own, set once, and a
//! search reads it as a plain slice the kernels measure in place, with no
//! copy word by word (RULES.md D2903).

use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Arc, OnceLock};

use super::graph::{NONE, slot};
use crate::sync::Alone;

/// \[DESIGN\] The bits of a list's degree word that hold its degree, enough
/// for M0 = 2 * MAX_M. The bits above them hold how many of its first
/// neighbours the heuristic kept, plus one, or 0 if not known
/// (`insert::choose`).
pub const DEGREE_BITS: u32 = 16;
/// The degree's bits.
const DEGREE_MASK: u32 = (1 << DEGREE_BITS) - 1;

/// \[DESIGN\] (RULES.md D2903) The bytes a node's full vector takes past
/// its floats, its cell and the counts of its shared slice.
pub const VECTOR_CELL_BYTES: usize = size_of::<OnceLock<Arc<[f32]>>>().saturating_add(size_of::<usize>().saturating_mul(2));

/// What a node appended holds besides its lists.
pub struct Fields<'a> {
    /// Its row, vector hash and count.
    pub entry: (u64, u64, u32),
    /// Its top layer.
    pub level: u8,
    /// Its vector's floats, or its code.
    pub vector: Words<'a>,
    /// The squared norm of the vector a search reads.
    pub norm: f32,
    /// The next node of its vector hash, or `NONE`.
    pub same: u32,
}

/// A node's vector as appended.
#[derive(Clone, Copy)]
pub enum Words<'a> {
    /// Full precision.
    Floats(&'a [f32]),
    /// A code.
    Code(&'a [u8]),
}

/// A graph's nodes.
pub struct Nodes {
    dims: usize,
    /// M0 and M.
    m: (usize, usize),
    /// The bytes of a code, 0 if full vectors are kept.
    code_bytes: usize,
    /// The nodes the arrays hold room for.
    cap: usize,
    /// The upper blocks they hold room for.
    upper_cap: usize,
    /// Each node's full vector, set as it is appended, if full vectors
    /// are kept (RULES.md D2903).
    vectors: Box<[OnceLock<Arc<[f32]>>]>,
    codes: Box<[AtomicU8]>,
    norms: Box<[AtomicU32]>,
    rows: Box<[AtomicU64]>,
    counts: Box<[AtomicU32]>,
    levels: Box<[AtomicU8]>,
    hashes: Box<[AtomicU64]>,
    same: Box<[AtomicU32]>,
    links0: Box<[AtomicU32]>,
    upper: Box<[AtomicU32]>,
    upper_at: Box<[AtomicU32]>,
    incoming: Box<[AtomicU32]>,
    /// The nodes appended, alone on its lines, as every append writes it
    /// and every hop reads the words beside it (RULES.md D782).
    len: Alone<AtomicUsize>,
    /// The upper blocks given out.
    blocks: Alone<AtomicUsize>,
    /// Whether a larger copy, or a graph of a new epoch, took their place.
    retired: AtomicBool,
}

/// `n` words, each its default.
fn atoms<T: Default>(n: usize) -> Box<[T]> {
    (0..n).map(|_| T::default()).collect()
}

/// Copies the words of `from` into `to`, as many as both hold.
fn copy_u32(from: &[AtomicU32], to: &[AtomicU32]) {
    to.iter().zip(from).for_each(|(t, f)| t.store(f.load(Relaxed), Relaxed));
}

/// As `copy_u32`, of `u64` words.
fn copy_u64(from: &[AtomicU64], to: &[AtomicU64]) {
    to.iter().zip(from).for_each(|(t, f)| t.store(f.load(Relaxed), Relaxed));
}

/// As `copy_u32`, of bytes.
fn copy_u8(from: &[AtomicU8], to: &[AtomicU8]) {
    to.iter().zip(from).for_each(|(t, f)| t.store(f.load(Relaxed), Relaxed));
}

/// The span `[at * width, (at + 1) * width)` of an array.
fn span_of<T>(array: &[T], at: usize, width: usize) -> &[T] {
    array.get(at.saturating_mul(width)..at.saturating_add(1).saturating_mul(width)).unwrap_or_default()
}

/// The degree a list's degree word holds.
#[inline]
pub fn degree_of(word: u32) -> usize {
    slot(word & DEGREE_MASK)
}

impl Nodes {
    /// Arrays of vectors of `dims`, M0 and M `m`, codes of `code_bytes` (0
    /// for full vectors), with room for `cap` nodes and `upper_cap` upper
    /// blocks.
    pub fn new(dims: usize, m: (usize, usize), code_bytes: usize, (cap, upper_cap): (usize, usize)) -> Nodes {
        let vectors = if code_bytes == 0 { cap } else { 0 };
        Nodes {
            dims,
            m,
            code_bytes,
            cap,
            upper_cap,
            vectors: (0..vectors).map(|_| OnceLock::new()).collect(),
            codes: atoms(cap.saturating_mul(code_bytes)),
            norms: atoms(cap),
            rows: atoms(cap),
            counts: atoms(cap),
            levels: atoms(cap),
            hashes: atoms(cap),
            same: atoms(cap),
            links0: atoms(cap.saturating_mul(m.0.saturating_add(1))),
            upper: atoms(upper_cap.saturating_mul(m.1.saturating_add(1))),
            upper_at: atoms(cap),
            incoming: atoms(cap),
            len: Alone(AtomicUsize::new(0)),
            blocks: Alone(AtomicUsize::new(0)),
            retired: AtomicBool::new(false),
        }
    }

    /// A copy with room for `cap` nodes and `upper_cap` blocks, at least
    /// as many as it holds, and its vectors kept as `code_bytes` say. A
    /// node's vector is copied only if kept the same way.
    pub fn copied(&self, (cap, upper_cap): (usize, usize), code_bytes: usize) -> Nodes {
        let (len, blocks) = (self.len(), self.blocks.0.load(Acquire));
        let out = Nodes::new(self.dims, self.m, code_bytes, (cap.max(len), upper_cap.max(blocks)));
        if code_bytes == self.code_bytes {
            out.vectors.iter().zip(&self.vectors).for_each(|(to, from)| {
                if let Some(vector) = from.get() {
                    let _first = to.set(Arc::clone(vector));
                }
            });
            copy_u8(&self.codes, &out.codes);
            copy_u32(&self.norms, &out.norms);
        }
        copy_u64(&self.rows, &out.rows);
        copy_u32(&self.counts, &out.counts);
        copy_u8(&self.levels, &out.levels);
        copy_u64(&self.hashes, &out.hashes);
        copy_u32(&self.same, &out.same);
        copy_u32(&self.links0, &out.links0);
        copy_u32(&self.upper, &out.upper);
        copy_u32(&self.upper_at, &out.upper_at);
        copy_u32(&self.incoming, &out.incoming);
        out.blocks.0.store(blocks, Relaxed);
        out.len.0.store(len, Release);
        out
    }

    /// The room it has, in nodes and upper blocks.
    pub fn capacity(&self) -> (usize, usize) {
        (self.cap, self.upper_cap)
    }

    /// The nodes appended.
    #[inline]
    pub fn len(&self) -> usize {
        self.len.0.load(Acquire)
    }

    /// Whether a node of top layer `level` has room.
    pub fn room(&self, level: u8) -> bool {
        self.len() < self.cap && self.blocks.0.load(Acquire).saturating_add(usize::from(level)) <= self.upper_cap
    }

    /// Marks it retired, a larger copy or a new graph in its place.
    pub fn retire(&self) {
        self.retired.store(true, Release);
    }

    /// Whether it is retired.
    #[inline]
    pub fn is_retired(&self) -> bool {
        self.retired.load(Acquire)
    }

    /// Appends a node of `fields`, if it has room, and gives its id. The
    /// caller lets no other append run meanwhile. Its words are written
    /// before its count is, so a reader that sees the count sees them.
    pub fn append(&self, fields: &Fields<'_>, level_blocks: Option<u32>) -> Option<u32> {
        let at = self.len();
        let id = u32::try_from(at).ok().filter(|id| *id < NONE && at < self.cap)?;
        let (row, hash, count) = fields.entry;
        self.rows.get(at)?.store(row, Relaxed);
        self.hashes.get(at)?.store(hash, Relaxed);
        self.counts.get(at)?.store(count, Relaxed);
        self.levels.get(at)?.store(fields.level, Relaxed);
        self.same.get(at)?.store(fields.same, Relaxed);
        self.norms.get(at)?.store(fields.norm.to_bits(), Relaxed);
        self.upper_at.get(at)?.store(level_blocks.unwrap_or(NONE), Relaxed);
        match fields.vector {
            Words::Floats(v) => {
                let _first = self.vectors.get(at).map(|cell| cell.set(Arc::from(v.get(..self.dims).unwrap_or(v))));
            }
            Words::Code(c) => span_of(&self.codes, at, self.code_bytes).iter().zip(c).for_each(|(w, b)| w.store(*b, Relaxed)),
        }
        self.len.0.store(at.saturating_add(1), Release);
        Some(id)
    }

    /// Gives out `level` upper blocks for a node to append, the first's
    /// number, or none for a node of layer 0 alone. The caller lets no
    /// other append run meanwhile and has seen there is room.
    pub fn take_blocks(&self, level: u8) -> Option<u32> {
        if level == 0 {
            return None;
        }
        let first = self.blocks.0.load(Acquire);
        self.blocks.0.store(first.saturating_add(usize::from(level)), Release);
        u32::try_from(first).ok()
    }

    /// Node `id`'s row.
    #[inline]
    pub fn row(&self, id: u32) -> u64 {
        self.rows.get(slot(id)).map_or(0, |w| w.load(Relaxed))
    }

    /// Node `id`'s count of inserts not removed.
    #[inline]
    pub fn count(&self, id: u32) -> u32 {
        self.counts.get(slot(id)).map_or(0, |w| w.load(Relaxed))
    }

    /// Changes node `id`'s count by one, up if `up`, and gives it before
    /// and after; none past its bounds. The caller lets no other change of
    /// a count run meanwhile.
    pub fn recount_one(&self, id: u32, up: bool) -> Option<(u32, u32)> {
        let word = self.counts.get(slot(id))?;
        let before = word.load(Relaxed);
        let after = if up { before.checked_add(1)? } else { before.checked_sub(1)? };
        word.store(after, Relaxed);
        Some((before, after))
    }

    /// Node `id`'s top layer.
    #[inline]
    pub fn level(&self, id: u32) -> Option<u8> {
        (slot(id) < self.len()).then(|| self.levels.get(slot(id)).map_or(0, |w| w.load(Relaxed)))
    }

    /// Node `id`'s vector hash.
    pub fn hash(&self, id: u32) -> u64 {
        self.hashes.get(slot(id)).map_or(0, |w| w.load(Relaxed))
    }

    /// The next node of node `id`'s vector hash, or `NONE`.
    pub fn same(&self, id: u32) -> u32 {
        self.same.get(slot(id)).map_or(NONE, |w| w.load(Relaxed))
    }

    /// Node `id`'s vector's squared norm.
    #[inline]
    pub fn norm(&self, id: u32) -> f32 {
        self.norms.get(slot(id)).map_or(0.0, |w| f32::from_bits(w.load(Relaxed)))
    }

    /// Sets node `id`'s vector's squared norm, as when its vectors are coded.
    pub fn set_norm(&self, id: u32, norm: f32) {
        if let Some(w) = self.norms.get(slot(id)) {
            w.store(norm.to_bits(), Relaxed);
        }
    }

    /// Node `id`'s full vector, read in place, if full vectors are kept
    /// and it is appended (RULES.md D2903).
    #[inline]
    pub fn vector(&self, id: u32) -> Option<&[f32]> {
        self.vectors.get(slot(id))?.get().map(|vector| &**vector)
    }

    /// Node `id`'s floats into `out`, if full vectors are kept.
    #[inline]
    pub fn floats(&self, id: u32, out: &mut [f32]) -> bool {
        if self.code_bytes != 0 {
            return false;
        }
        let vector = self.vector(id).unwrap_or_default();
        if let Some((head, tail)) = out.split_at_mut_checked(vector.len().min(out.len())) {
            head.copy_from_slice(vector.get(..head.len()).unwrap_or_default());
            tail.fill(0.0);
        }
        true
    }

    /// Node `id`'s floats appended to `out`, if full vectors are kept.
    #[inline]
    pub fn extend_floats(&self, id: u32, out: &mut Vec<f32>) {
        out.extend_from_slice(self.vector(id).unwrap_or_default());
    }

    /// Node `id`'s code appended to `out`, if codes are kept.
    #[inline]
    pub fn extend_code(&self, id: u32, out: &mut Vec<u8>) {
        out.extend(span_of(&self.codes, slot(id), self.code_bytes).iter().map(|w| w.load(Relaxed)));
    }

    /// Writes node `id`'s code, as when its vectors are coded.
    pub fn set_code(&self, id: u32, code: &[u8]) {
        span_of(&self.codes, slot(id), self.code_bytes).iter().zip(code).for_each(|(w, b)| w.store(*b, Relaxed));
    }

    /// The degree word of `id`'s list on `level` and its ids.
    fn list(&self, id: u32, level: u8) -> Option<(&AtomicU32, &[AtomicU32])> {
        let words = if level == 0 {
            span_of(&self.links0, slot(id), self.m.0.saturating_add(1))
        } else {
            if level > self.level(id)? {
                return None;
            }
            let first = self.upper_at.get(slot(id))?.load(Relaxed);
            let block = slot(first).saturating_add(usize::from(level).saturating_sub(1));
            span_of(&self.upper, block, self.m.1.saturating_add(1))
        };
        words.split_first()
    }

    /// Node `id`'s neighbours on `level`.
    #[inline]
    pub fn links(&self, id: u32, level: u8) -> Links<'_> {
        match self.list(id, level) {
            Some((word, ids)) => Links { ids: ids.get(..degree_of(word.load(Acquire))).unwrap_or_default().iter() },
            None => Links { ids: std::slice::Iter::default() },
        }
    }

    /// How many of node `id`'s first neighbours on `level` the heuristic
    /// kept, if known.
    pub fn kept(&self, id: u32, level: u8) -> Option<usize> {
        let (word, _) = self.list(id, level)?;
        slot(word.load(Acquire) >> DEGREE_BITS).checked_sub(1)
    }

    /// Makes node `id`'s list on `level` `ids`, at most the layer's most,
    /// the first `kept` those the heuristic kept, if known. Layer 0's
    /// incoming counts follow. The caller holds the node's lock, or the
    /// graph alone.
    pub fn set_links(&self, (id, level): (u32, u8), ids: &[u32], kept: Option<usize>) {
        let Some((word, slots)) = self.list(id, level) else { return };
        let n = ids.len().min(slots.len());
        if level == 0 {
            let old = degree_of(word.load(Acquire));
            slots.iter().take(old).for_each(|e| self.tally(e.load(Relaxed), false));
            ids.iter().take(n).for_each(|e| self.tally(*e, true));
        }
        slots.iter().zip(ids).for_each(|(s, i)| s.store(*i, Relaxed));
        let known = kept.map_or(0, |k| u32::try_from(k.min(n).saturating_add(1)).unwrap_or(0));
        word.store(u32::try_from(n).unwrap_or(0) | known.checked_shl(DEGREE_BITS).unwrap_or(0), Release);
    }

    /// Adds `new` to node `id`'s list on `level`, if it has room, and gives
    /// whether it had. The caller holds the node's lock, or the graph alone.
    pub fn push_link(&self, (id, level): (u32, u8), new: u32) -> bool {
        let Some((word, slots)) = self.list(id, level) else { return false };
        let at = degree_of(word.load(Acquire));
        let Some(free) = slots.get(at) else { return false };
        free.store(new, Relaxed);
        if level == 0 {
            self.tally(new, true);
        }
        // The new neighbour was not weighed by the heuristic, so which of
        // the list it kept is no longer known.
        word.store(u32::try_from(at.saturating_add(1)).unwrap_or(0), Release);
        true
    }

    /// How many of layer 0's lists hold node `id`.
    pub fn incoming(&self, id: u32) -> u32 {
        self.incoming.get(slot(id)).map_or(0, |w| w.load(Relaxed))
    }

    /// Counts one list more holding node `id` if `up`, else one fewer.
    fn tally(&self, id: u32, up: bool) {
        if let Some(n) = self.incoming.get(slot(id)) {
            // A count of lists, never past the lists there are, so the
            // step neither wraps up nor, held by a list, down.
            let mut c = n.load(Relaxed);
            loop {
                let next = if up { c.saturating_add(1) } else { c.saturating_sub(1) };
                match n.compare_exchange_weak(c, next, Relaxed, Relaxed) {
                    Ok(_) => return,
                    Err(now) => c = now,
                }
            }
        }
    }

    /// Counts again how many of layer 0's lists hold each node, as when an
    /// image is read, whose lists name nodes not yet added.
    pub fn recount(&self) {
        self.incoming.iter().for_each(|w| w.store(0, Relaxed));
        for id in 0..u32::try_from(self.len()).unwrap_or(NONE) {
            for e in self.links(id, 0) {
                self.tally(e, true);
            }
        }
    }
}

/// A list's ids, each read as it is reached.
pub struct Links<'a> {
    ids: std::slice::Iter<'a, AtomicU32>,
}

impl Iterator for Links<'_> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<u32> {
        self.ids.next().map(|w| w.load(Relaxed))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.ids.size_hint()
    }
}

impl ExactSizeIterator for Links<'_> {}
