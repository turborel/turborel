//! \[DESIGN\] (RULES.md D1584) An HNSW graph's changes as its log holds
//! them, so a copy that applies them holds the graph that made them and
//! recomputes nothing. Each change is a delta, and each is pushed onto the
//! index's queue (`Pending`) as it is made. A list's delta is pushed while
//! its node's lock is held, a node's and a count's while the graph's
//! hashes are, and the entry's and maintenance's under the graph's write
//! lock. So the queue holds the changes of each list, node and count in
//! the order they were made. Changes of different nodes interleave, which
//! changes nothing, as no delta reads another node's.
//!
//! A delta states what its node now holds, never a step from what it held.
//! A node is its row, hash, count, top layer and vector or code, and comes
//! at the id the primary gave it. A list is written whole, as its node's
//! image writes it. An added id is added unless held. A count is the count
//! now. So a delta applied twice, or over an image written while it was
//! made, leaves what it left once. The two that are not, the codec trained
//! and the graph compacted, are made only under the graph's write lock, and
//! the image is written after them.
//!
//! The queue is drained after each change, its deltas numbered on from the
//! last, appended to the index's own log and handed to the index's sink,
//! which logs them for the members of a group (`LinkSink`). The number of
//! the last is the graph's sequence (`Hnsw::structure_seq`).

use std::sync::atomic::Ordering::{AcqRel, Acquire, Release};
use std::sync::{Arc, Mutex, MutexGuard};

use super::Hnsw;
use super::chain::{Tail, corrupt, put_floats, put_varint};
use super::graph::{Graph, NONE};
use super::measure::Codec;
use crate::error::Result;
use crate::sync::{lock, lock_builtin, read};

/// \[DESIGN\] (RULES.md D1584) Where an index's deltas go once made, as
/// its log record for the members of a group.
pub trait LinkSink: Send + Sync {
    /// Takes `deltas`, each its length as a varint and then its bytes,
    /// numbered from `first` in order.
    ///
    /// # Errors
    ///
    /// The log's. The deltas are made, so the database stops taking
    /// changes.
    fn take(&self, first: u64, deltas: &[u8]) -> Result<()>;
}

/// A node appended: its id, row, hash, count, top layer and words.
const NODE: u8 = 1;
/// A node's count now: its id and count.
const COUNT: u8 = 2;
/// A list now: its node, layer, kept count plus one (0 if not known), and
/// its ids as steps.
const LIST: u8 = 3;
/// An id added to a list unless held: its node, layer and the id.
const ADDED: u8 = 4;
/// The entry plus one (0 for none) and the top layer.
const ENTRY: u8 = 5;
/// A codec trained: its bytes. Every node is coded by it.
const CODEC: u8 = 6;
/// The graph compacted (`Graph::compacted`).
const COMPACT: u8 = 7;

/// An index's deltas made and not yet drained, their count and bytes.
#[derive(Default)]
pub struct Pending {
    queue: Mutex<(u64, Vec<u8>)>,
}

impl Pending {
    /// Pushes `delta` after those pushed before.
    pub fn push(&self, delta: &[u8]) {
        Held(lock_builtin(&self.queue)).push(delta);
    }

    /// The queue, held, so a change made while it is held is pushed before
    /// any delta another writer makes once it sees the change. A node is
    /// appended so, as a list naming it may be pushed as soon as it is.
    pub fn hold(&self) -> Held<'_> {
        Held(lock_builtin(&self.queue))
    }

    /// The deltas pushed, taken, and their count.
    pub fn take(&self) -> (u64, Vec<u8>) {
        std::mem::take(&mut *lock_builtin(&self.queue))
    }
}

/// An index's queue of deltas, held.
pub struct Held<'a>(MutexGuard<'a, (u64, Vec<u8>)>);

impl Held<'_> {
    /// Pushes `delta` after those pushed before.
    pub fn push(&mut self, delta: &[u8]) {
        let queue = &mut *self.0;
        queue.0 = queue.0.saturating_add(1);
        put_varint(&mut queue.1, u64::try_from(delta.len()).unwrap_or(u64::MAX));
        queue.1.extend_from_slice(delta);
    }
}

/// Node `id` of `graph` as it is now, its vector read into `buf`.
pub fn node(graph: &Graph, id: u32, buf: &mut [f32]) -> Vec<u8> {
    let mut d = vec![NODE];
    put_varint(&mut d, u64::from(id));
    put_varint(&mut d, graph.row(id));
    d.extend_from_slice(&graph.hash(id).to_le_bytes());
    put_varint(&mut d, u64::from(graph.count_of(id)));
    d.push(graph.level(id).unwrap_or(0));
    match graph.code(id) {
        Some(code) => d.extend_from_slice(&code),
        None => put_floats(&mut d, graph.vector(id, buf)),
    }
    d
}

/// Node `id`'s count now.
pub fn count(graph: &Graph, id: u32) -> Vec<u8> {
    let mut d = vec![COUNT];
    put_varint(&mut d, u64::from(id));
    put_varint(&mut d, u64::from(graph.count_of(id)));
    d
}

/// Node `id`'s list on `level` now, its ids as zigzag steps from the one
/// before, as the image writes them.
pub fn list(graph: &Graph, id: u32, level: u8) -> Vec<u8> {
    let ids: Vec<u32> = graph.links(id, level).collect();
    let mut d = vec![LIST];
    put_varint(&mut d, u64::from(id));
    d.push(level);
    let kept = graph.kept(id, level).map(|k| k.min(ids.len()));
    put_varint(&mut d, kept.map_or(0, |k| u64::try_from(k).unwrap_or(0).saturating_add(1)));
    put_varint(&mut d, u64::try_from(ids.len()).unwrap_or(0));
    let mut before = 0_u32;
    for e in ids {
        put_varint(&mut d, step(before, e));
        before = e;
    }
    d
}

/// `new` added to node `id`'s list on `level`.
pub fn added((id, level, new): (u32, u8, u32)) -> Vec<u8> {
    let mut d = vec![ADDED];
    put_varint(&mut d, u64::from(id));
    d.push(level);
    put_varint(&mut d, u64::from(new));
    d
}

/// The entry and top layer now.
pub fn entry(graph: &Graph) -> Vec<u8> {
    let mut d = vec![ENTRY];
    let entry = graph.entry();
    put_varint(&mut d, if entry == NONE { 0 } else { u64::from(entry).saturating_add(1) });
    d.push(graph.top());
    d
}

/// A codec trained, of `bytes`.
pub fn codec(bytes: &[u8]) -> Vec<u8> {
    let mut d = vec![CODEC];
    d.extend_from_slice(bytes);
    d
}

/// The graph compacted.
pub fn compact() -> Vec<u8> {
    vec![COMPACT]
}

/// The deltas that make `before` the graph `after`, the same nodes with
/// lists chosen again, as maintenance repairs them: each list changed, and
/// the entry if it changed.
pub fn changed_lists(before: &Graph, after: &Graph) -> Vec<Vec<u8>> {
    let mut deltas = Vec::new();
    for id in 0..u32::try_from(after.len()).unwrap_or(NONE) {
        for level in 0..=after.level(id).unwrap_or(0) {
            if !before.links(id, level).eq(after.links(id, level)) || before.kept(id, level) != after.kept(id, level) {
                deltas.push(list(after, id, level));
            }
        }
    }
    if (before.entry(), before.top()) != (after.entry(), after.top()) {
        deltas.push(entry(after));
    }
    deltas
}

/// The zigzag step from `before` to `n`.
fn step(before: u32, n: u32) -> u64 {
    match n.checked_sub(before) {
        Some(up) => u64::from(up).saturating_mul(2),
        None => u64::from(before.saturating_sub(n)).saturating_mul(2).saturating_sub(1),
    }
}

/// The id `code` steps to from `before`.
fn stepped(before: u32, code: u64) -> Option<u32> {
    let size = u32::try_from(code.div_ceil(2)).ok()?;
    if code.is_multiple_of(2) { before.checked_add(size) } else { before.checked_sub(size) }
}

/// The bytes of a delta, read in turn.
pub struct Bytes<'a> {
    rest: &'a [u8],
}

impl<'a> Bytes<'a> {
    /// The bytes of `rest`, from their start.
    pub fn new(rest: &'a [u8]) -> Bytes<'a> {
        Bytes { rest }
    }

    /// Whether every byte is read.
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// The next `n` bytes.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 past the end.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (now, rest) = self.rest.split_at_checked(n).ok_or_else(|| corrupt("a graph delta is cut short"))?;
        self.rest = rest;
        Ok(now)
    }

    /// The next byte.
    ///
    /// # Errors
    ///
    /// As `take`.
    pub fn u8(&mut self) -> Result<u8> {
        self.take(1)?.first().copied().ok_or_else(|| corrupt("a graph delta is cut short"))
    }

    /// The next LEB128 varint.
    ///
    /// # Errors
    ///
    /// As `take`, and SQLCODE -916 past 64 bits.
    pub fn varint(&mut self) -> Result<u64> {
        let mut value = 0_u64;
        for shift in (0..u64::BITS).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7F).checked_shl(shift).unwrap_or(0);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(corrupt("a varint is longer than 64 bits"))
    }

    /// The next varint, as a node id.
    ///
    /// # Errors
    ///
    /// As `varint`, and SQLCODE -916 for no id.
    pub fn id(&mut self) -> Result<u32> {
        u32::try_from(self.varint()?).ok().filter(|id| *id < NONE).ok_or_else(|| corrupt("a graph delta names no node"))
    }

    /// The next delta of a run, as its length and bytes.
    ///
    /// # Errors
    ///
    /// As `take`.
    pub fn delta(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(self.varint()?).map_err(|_| corrupt("a graph delta is too long"))?;
        self.take(len)
    }
}

/// What a delta's codec is read by: the bytes of one, into the codec.
pub type CodecOf<'a> = &'a dyn Fn(&[u8]) -> Result<Arc<dyn Codec>>;

/// Applies `delta` to `graph`, which nothing else changes meanwhile.
///
/// # Errors
///
/// SQLCODE -916 for a malformed delta, or one naming a node the graph
/// lacks.
pub fn apply(graph: &mut Graph, delta: &[u8], codec_of: CodecOf<'_>) -> Result<()> {
    let mut b = Bytes::new(delta);
    match b.u8()? {
        NODE => apply_node(graph, &mut b)?,
        COUNT => {
            let (id, now) = (b.id()?, u32::try_from(b.varint()?).map_err(|_| corrupt("a count is too large"))?);
            known(graph, id)?;
            while graph.count_of(id) != now {
                graph.count(id, graph.count_of(id) < now);
            }
        }
        LIST => apply_list(graph, &mut b)?,
        ADDED => {
            let (id, level, new) = (b.id()?, b.u8()?, b.id()?);
            known(graph, id)?;
            known(graph, new)?;
            if !graph.links(id, level).any(|e| e == new) {
                graph.push_link(id, level, new);
            }
        }
        ENTRY => {
            let entry = b.varint()?;
            let entry = if entry == 0 { NONE } else { u32::try_from(entry.saturating_sub(1)).unwrap_or(NONE) };
            graph.set_entry(entry, b.u8()?);
        }
        CODEC => {
            if graph.code_bytes().is_none() {
                let codec = codec_of(b.take(delta.len().saturating_sub(1))?)?;
                recode(graph, codec);
            }
            return Ok(());
        }
        COMPACT => {
            let compacted = graph.compacted();
            *graph = compacted;
        }
        _ => return Err(corrupt("a graph delta is of no known kind")),
    }
    graph.changed();
    if b.is_empty() { Ok(()) } else { Err(corrupt("a graph delta is longer than its kind")) }
}

/// Errs unless `graph` holds node `id`.
fn known(graph: &Graph, id: u32) -> Result<()> {
    if usize::try_from(id).is_ok_and(|at| at < graph.len()) { Ok(()) } else { Err(corrupt("a graph delta names no node")) }
}

/// Applies the node `b` holds, the rest of its delta, unless held.
fn apply_node(graph: &mut Graph, b: &mut Bytes<'_>) -> Result<()> {
    let id = b.id()?;
    let row = b.varint()?;
    let hash = u64::from_le_bytes(b.take(8)?.try_into().map_err(|_| corrupt("a hash is cut short"))?);
    let count = u32::try_from(b.varint()?).map_err(|_| corrupt("a count is too large"))?;
    let level = b.u8()?;
    let at = usize::try_from(id).map_err(|_| corrupt("a node id is out of range"))?;
    if at < graph.len() {
        b.take(b.rest.len())?;
        return Ok(());
    }
    if at != graph.len() || level > super::random::MAX_LEVEL {
        return Err(corrupt("a node is appended out of order"));
    }
    match graph.code_bytes() {
        Some(bytes) => {
            let code = b.take(bytes)?.to_vec();
            graph.push_code((row, hash, count), level, &code);
        }
        None => {
            let mut floats = vec![0.0_f32; graph.dims];
            for x in &mut floats {
                *x = f32::from_bits(u32::from_le_bytes(b.take(4)?.try_into().map_err(|_| corrupt("a float is cut short"))?));
            }
            graph.push((row, hash, count), level, &floats);
        }
    }
    Ok(())
}

/// Applies the list `b` holds, the rest of its delta.
fn apply_list(graph: &Graph, b: &mut Bytes<'_>) -> Result<()> {
    let (id, level) = (b.id()?, b.u8()?);
    known(graph, id)?;
    let len = usize::try_from(b.varint()?).ok();
    let kept = match len {
        Some(0) => None,
        Some(k) => Some(k.saturating_sub(1)),
        None => return Err(corrupt("a kept count is too large")),
    };
    let n = usize::try_from(b.varint()?).ok().filter(|n| *n <= graph.most(level)).ok_or_else(|| corrupt("a list is too long"))?;
    let mut ids = Vec::with_capacity(n);
    let mut before = 0_u32;
    for _ in 0..n {
        before = stepped(before, b.varint()?).ok_or_else(|| corrupt("a neighbour names no node"))?;
        known(graph, before)?;
        ids.push(before);
    }
    if kept.is_some_and(|k| k > n) || graph.level(id).is_none_or(|top| top < level) {
        return Err(corrupt("a list is out of its node's range"));
    }
    graph.set_links_kept(id, level, &ids, kept);
    Ok(())
}

/// Keeps `graph`'s vectors as codes of `codec`.
pub fn recode(graph: &mut Graph, codec: Arc<dyn Codec>) {
    let bytes = codec.code_bytes();
    let mut encoded = vec![0_u8; graph.len().saturating_mul(bytes)];
    let mut buf = vec![0.0_f32; graph.dims];
    for (id, code) in (0..u32::try_from(graph.len()).unwrap_or(NONE)).zip(encoded.chunks_exact_mut(bytes.max(1))) {
        codec.encode(graph.vector(id, &mut buf), code);
    }
    graph.recode(codec, &encoded);
}

/// Applies each delta of the run `deltas` to `graph`, as `apply`. Gives
/// how many there were.
///
/// # Errors
///
/// As `apply`.
pub fn apply_run(graph: &mut Graph, deltas: &[u8], codec_of: CodecOf<'_>) -> Result<u64> {
    let mut b = Bytes::new(deltas);
    let mut n = 0_u64;
    while !b.is_empty() {
        apply(graph, b.delta()?, codec_of)?;
        n = n.saturating_add(1);
    }
    Ok(n)
}

impl Hnsw {
    /// Pushes the deltas of the whole of `graph`, as a load made it, its
    /// codec's bytes `book` if it keeps codes: the codec, each node and its
    /// lists, and the entry. The graph's write lock is held.
    pub(super) fn whole(&self, graph: &Graph, book: Option<&[u8]>) {
        let mut pending = self.inner.pending.hold();
        if let Some(book) = book {
            pending.push(&codec(book));
        }
        let mut buf = vec![0.0_f32; graph.dims];
        for id in 0..u32::try_from(graph.len()).unwrap_or(NONE) {
            pending.push(&node(graph, id, &mut buf));
            for level in 0..=graph.level(id).unwrap_or(0) {
                pending.push(&list(graph, id, level));
            }
        }
        pending.push(&entry(graph));
    }

    /// Logs the deltas the queue holds: appends them to the index's own
    /// log as one record, its count and length and then the run, numbers
    /// them on, and hands them to the sink. The log's lock is held
    /// throughout, so runs are logged and handed over in the queue's order.
    ///
    /// # Errors
    ///
    /// The buffer pool's, or the sink's. The changes are made, so the
    /// database stops taking changes.
    pub(super) fn flush(&self) -> Result<()> {
        self.logged(&mut lock(&self.inner.log)?)
    }

    /// `flush`, the log's lock held as `log`.
    ///
    /// # Errors
    ///
    /// As `flush`.
    pub(super) fn logged(&self, log: &mut (Tail, u64)) -> Result<()> {
        let inner = &*self.inner;
        let (n, run) = inner.pending.take();
        if n == 0 {
            return Ok(());
        }
        let mut record = Vec::with_capacity(run.len().saturating_add(16));
        put_varint(&mut record, n);
        put_varint(&mut record, u64::try_from(run.len()).unwrap_or(u64::MAX));
        record.extend_from_slice(&run);
        log.0.append(&inner.pool, inner.file, &record)?;
        log.1 = log.1.saturating_add(n);
        let first = inner.seq.fetch_add(n, AcqRel).saturating_add(1);
        let sink = read(&inner.sink)?.clone();
        sink.map_or(Ok(()), |sink| sink.take(first, &run))
    }

    /// Gives the index `sink`, which takes its deltas from now on, or none.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn link_to(&self, sink: Option<Arc<dyn LinkSink>>) -> Result<()> {
        *crate::sync::write(&self.inner.sink)? = sink;
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1584) Makes the index follow another copy's
    /// deltas, or stop. A copy following changes its graph by the deltas
    /// alone, so its maintenance trains, repairs and compacts nothing, and
    /// only writes its image.
    pub fn follow(&self, following: bool) {
        self.inner.following.store(following, Release);
    }

    /// Whether the index follows another copy's deltas.
    pub fn following(&self) -> bool {
        self.inner.following.load(Acquire)
    }

    /// \[DESIGN\] (RULES.md D1584) Applies the run `deltas`, numbered from
    /// `first`, as another copy logged them. Those it holds already, by
    /// its sequence, are passed over. They are appended to its own log, so
    /// the copy keeps them across a restart.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 for a malformed run, or one past a gap in the
    /// sequence. The buffer pool's.
    pub fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<()> {
        let inner = &*self.inner;
        // The graph before the log, as `save` takes them.
        let mut graph = crate::sync::write(&inner.graph)?;
        let mut log = lock(&inner.log)?;
        let seq = inner.seq.load(Acquire);
        if first > seq.saturating_add(1) {
            return Err(corrupt("a graph's deltas skip some of its sequence"));
        }
        let mut b = Bytes::new(deltas);
        for _ in first..=seq {
            if b.is_empty() {
                return Ok(());
            }
            b.delta()?;
        }
        let run = b.rest;
        let quantizer = inner.quantizer.clone();
        let dims = inner.dims;
        let codec_of = move |bytes: &[u8]| -> Result<Arc<dyn Codec>> {
            quantizer.as_ref().ok_or_else(|| corrupt("a codec is logged for an index with no quantizer"))?.read(bytes, dims)
        };
        let n = apply_run(&mut graph, run, &codec_of)?;
        super::keep::reserve_for(&mut *lock(&inner.memory)?, &graph)?;
        drop(graph);
        let mut record = Vec::with_capacity(run.len().saturating_add(16));
        put_varint(&mut record, n);
        put_varint(&mut record, u64::try_from(run.len()).unwrap_or(u64::MAX));
        record.extend_from_slice(run);
        log.0.append(&inner.pool, inner.file, &record)?;
        log.1 = log.1.saturating_add(n);
        inner.seq.store(seq.saturating_add(n), Release);
        Ok(())
    }
}
