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

use std::sync::Arc;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Release};

use super::Hnsw;
use super::chain::{Tail, corrupt, put_floats, put_varint};
use super::graph::{Graph, NONE};
use super::measure::Codec;
use super::pruned::{Found, PRUNED};
use crate::engine::linked::{Applied, Bytes, Held, WholeRun, past_gap, step, stepped};
pub use crate::engine::linked::{LinkSink, Pending};
use crate::error::Result;
use crate::sync::{lock, read};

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
/// The graph emptied, as a run of the whole graph begins.
pub(crate) const RESET: u8 = 8;
/// A run of the whole graph ended (`WholeRun`). Nothing else.
const ENDED: u8 = 10;
/// The room a run's record takes beyond its deltas, two varints of a
/// u64, each of ten bytes at most.
const RUN_HEAD_BYTES: usize = 20;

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
        None => put_floats(&mut d, graph.vector(id, (&mut Vec::new(), buf))),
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

/// What a delta's codec is read by: the bytes of one, into the codec.
pub type CodecOf<'a> = &'a dyn Fn(&[u8]) -> Result<Arc<dyn Codec>>;

/// Applies `delta` to `graph`, which nothing else changes meanwhile. Gives
/// which list a pruned list found (`pruned::Found`), and of any other
/// delta, that it was applied.
///
/// # Errors
///
/// SQLCODE -916 for a malformed delta, or one naming a node the graph
/// lacks.
pub fn apply(graph: &mut Graph, delta: &[u8], codec_of: CodecOf<'_>) -> Result<Found> {
    let mut b = Bytes::new(delta);
    match b.u8()? {
        PRUNED => {
            let found = super::pruned::apply(graph, &mut b)?;
            return if b.is_empty() { Ok(found) } else { Err(corrupt("a graph delta is longer than its kind")) };
        }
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
            return Ok(Found::Before);
        }
        COMPACT => {
            let compacted = graph.compacted();
            *graph = compacted;
        }
        RESET => {
            let mut empty = Graph::new(graph.dims, (graph.m, graph.m0), None);
            empty.epoch = graph.epoch.wrapping_add(1);
            graph.nodes().retire();
            *graph = empty;
        }
        ENDED => return if b.is_empty() { Ok(Found::Before) } else { Err(corrupt("a graph delta is longer than its kind")) },
        _ => return Err(corrupt("a graph delta is of no known kind")),
    }
    graph.changed();
    if b.is_empty() { Ok(Found::Before) } else { Err(corrupt("a graph delta is longer than its kind")) }
}

/// Errs unless `graph` holds node `id`.
pub(super) fn known(graph: &Graph, id: u32) -> Result<()> {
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
        b.take(b.rest().len())?;
        return Ok(());
    }
    if at != graph.len() || level > super::random::MAX_LEVEL {
        return Err(corrupt("a node is appended out of order"));
    }
    if let Some(bytes) = graph.code_bytes() {
        let code = b.take(bytes)?.to_vec();
        let mut buf = vec![0.0_f32; graph.dims];
        graph.push_code((row, hash, count), level, &code, &mut buf);
        return Ok(());
    }
    let mut floats = vec![0.0_f32; graph.dims];
    for x in &mut floats {
        *x = f32::from_bits(u32::from_le_bytes(b.take(4)?.try_into().map_err(|_| corrupt("a float is cut short"))?));
    }
    graph.push((row, hash, count), level, &floats);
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
    let (mut buf, mut read) = (vec![0.0_f32; graph.dims], Vec::new());
    for (id, code) in (0..u32::try_from(graph.len()).unwrap_or(NONE)).zip(encoded.chunks_exact_mut(bytes.max(1))) {
        codec.encode(graph.vector(id, (&mut read, &mut buf)), code);
    }
    graph.recode(codec, &encoded);
}

/// Applies each delta of the run `deltas` to `graph`, as `apply`. Gives
/// how many there were, and whether the graph followed them all. It stops
/// at a pruned list that found neither list, which the graph cannot
/// follow.
///
/// # Errors
///
/// As `apply`.
pub fn apply_run(graph: &mut Graph, deltas: &[u8], codec_of: CodecOf<'_>) -> Result<(u64, bool)> {
    let mut b = Bytes::new(deltas);
    let mut n = 0_u64;
    while !b.is_empty() {
        if apply(graph, b.delta()?, codec_of)? == Found::Neither {
            return Ok((n, false));
        }
        n = n.saturating_add(1);
    }
    Ok((n, true))
}

/// Notes in `whole` a run of the whole graph `run` begins or ends.
///
/// # Errors
///
/// SQLCODE -916 for a malformed run.
fn noted(whole: &WholeRun, run: &[u8]) -> Result<()> {
    let mut b = Bytes::new(run);
    while !b.is_empty() {
        match b.delta()?.first().copied() {
            Some(RESET) => whole.begun(),
            Some(ENDED) => whole.ended(),
            Some(_) | None => {}
        }
    }
    Ok(())
}

impl Hnsw {
    /// Pushes onto `pending` the deltas of the whole of `graph`, its codec's
    /// bytes `book` if it keeps codes: the graph emptied, the codec, each
    /// node and its lists, and the entry.
    fn whole(pending: &mut Held<'_>, graph: &Graph, book: Option<&[u8]>) {
        pending.push(&[RESET]);
        if let Some(book) = book {
            pending.push(&codec(book));
        }
        let mut buf = vec![0.0_f32; graph.dims];
        let ids = 0..u32::try_from(graph.len()).unwrap_or(NONE);
        // Every node before any list, as a list names nodes after its own.
        for id in ids.clone() {
            pending.push(&node(graph, id, &mut buf));
        }
        for id in ids {
            for level in 0..=graph.level(id).unwrap_or(0) {
                pending.push(&list(graph, id, level));
            }
        }
        pending.push(&entry(graph));
        pending.push(&[ENDED]);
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
        self.logged(&mut *lock(&self.inner.log)?)
    }

    /// `flush`, the log's lock held as `log`.
    ///
    /// # Errors
    ///
    /// As `flush`.
    pub(super) fn logged(&self, log: &mut (Tail, u64)) -> Result<()> {
        let taken = self.inner.pending.take();
        self.log_run(log, taken, &mut |back| self.inner.pending.put_back(back))
    }

    /// Logs the deltas `pending` holds, as `logged`, the queue held.
    ///
    /// # Errors
    ///
    /// As `flush`.
    pub(super) fn logged_held(&self, log: &mut (Tail, u64), pending: &mut Held<'_>) -> Result<()> {
        let taken = pending.take();
        self.log_run(log, taken, &mut |back| pending.put_back(back))
    }

    /// Logs the `n` deltas `run`, taken of the queue, which `back` puts
    /// back if the log refuses them.
    fn log_run(&self, log: &mut (Tail, u64), (n, run): (u64, Vec<u8>), back: &mut dyn FnMut((u64, Vec<u8>))) -> Result<()> {
        let inner = &*self.inner;
        if n == 0 {
            return Ok(());
        }
        let mut record = Vec::with_capacity(run.len().saturating_add(RUN_HEAD_BYTES));
        put_varint(&mut record, n);
        put_varint(&mut record, u64::try_from(run.len()).unwrap_or(u64::MAX));
        record.extend_from_slice(&run);
        if let Err(e) = log.0.append(&inner.pool, inner.file, &record) {
            // Logged next time, as the change stands made.
            back((n, run));
            return Err(e);
        }
        log.1 = log.1.saturating_add(n);
        let first = inner.seq.fetch_add(n, AcqRel).saturating_add(1);
        // A copy following, that lost its primary's stream and inserts as
        // its rows are replayed, hands none on (RULES.md D1584).
        if self.following() {
            return Ok(());
        }
        let sink = read(&inner.sink)?.clone();
        sink.map_or(Ok(()), |sink| sink.take(first, &run))
    }

    /// Gives the index `sink`, which takes its deltas from now on, or none.
    /// \[DESIGN\] (RULES.md D1584) If `whole`, the sink's first run is the
    /// whole graph, which begins by emptying a copy, so a copy that applies
    /// it holds this graph whatever it held. An index is linked so once
    /// built, as the deltas of its build are logged before the index is, and
    /// no delta pushed before reaches the sink. Writers go on beside it. The
    /// queue is held as the graph is read, so a change made meanwhile is
    /// pushed after, and applied again over the run, which changes nothing.
    ///
    /// # Errors
    ///
    /// A poisoned lock. As `flush`.
    pub fn link_to(&self, sink: Option<Arc<dyn LinkSink>>, whole: bool) -> Result<()> {
        let inner = &*self.inner;
        let (graph, book) = self.codec_bytes()?;
        let mut log = lock(&inner.log)?;
        let mut pending = inner.pending.hold();
        let whole = whole && sink.is_some() && !self.following();
        if whole {
            inner.unfollowed.store(false, Release);
            pending.clear();
            Self::whole(&mut pending, &graph, graph.codec().is_some().then_some(book.as_slice()));
        }
        *crate::sync::write(&inner.sink)? = sink;
        drop((pending, graph));
        if whole { self.logged(&mut log) } else { Ok(()) }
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
    /// the copy keeps them across a restart. A pruned list of a list the
    /// copy never held loses the stream: the run is applied no further,
    /// and the copy passes over every run until one of the whole graph
    /// (`lost`).
    ///
    /// # Errors
    ///
    /// SQLCODE -916 for a malformed run, or one past a gap in the
    /// sequence. The buffer pool's.
    pub fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<Applied> {
        let inner = &*self.inner;
        // The graph before the log, as `save` takes them.
        let mut graph = crate::sync::write(&inner.graph)?;
        let mut log = lock(&inner.log)?;
        // A run of the whole graph is taken whatever the copy held.
        let whole = Bytes::new(deltas).delta().ok().and_then(|d| d.first().copied()) == Some(RESET);
        if !whole && inner.unfollowed.load(Acquire) {
            return Ok(Applied::Taken);
        }
        let seq = if whole { first.saturating_sub(1) } else { inner.seq.load(Acquire) };
        if let Some(lost) = past_gap(first, seq, inner.run.state())? {
            inner.unfollowed.store(true, Release);
            return Ok(lost);
        }
        let mut b = Bytes::new(deltas);
        for _ in first..=seq {
            if b.is_empty() {
                return Ok(Applied::Taken);
            }
            b.delta()?;
        }
        let run = b.rest();
        let quantizer = inner.quantizer.clone();
        let dims = inner.dims;
        let codec_of = move |bytes: &[u8]| -> Result<Arc<dyn Codec>> {
            quantizer.as_ref().ok_or_else(|| corrupt("a codec is logged for an index with no quantizer"))?.read(bytes, dims)
        };
        let (n, followed) = apply_run(&mut graph, run, &codec_of)?;
        noted(&inner.run, run)?;
        super::keep::reserve_for(&mut *lock(&inner.memory)?, &graph)?;
        drop(graph);
        inner.unfollowed.store(!followed, Release);
        if !followed {
            return Ok(Applied::Lost);
        }
        let mut record = Vec::with_capacity(run.len().saturating_add(RUN_HEAD_BYTES));
        put_varint(&mut record, n);
        put_varint(&mut record, u64::try_from(run.len()).unwrap_or(u64::MAX));
        record.extend_from_slice(run);
        log.0.append(&inner.pool, inner.file, &record)?;
        log.1 = log.1.saturating_add(n);
        inner.seq.store(seq.saturating_add(n), Release);
        Ok(Applied::Taken)
    }

    /// Whether it lost its primary's stream of deltas, so it waits for a
    /// run of the whole graph (`apply_linked`). Its fingerprint is then
    /// its graph's complement, so no member takes it for its primary's.
    pub fn lost(&self) -> bool {
        self.inner.unfollowed.load(Acquire)
    }

    /// \[DESIGN\] (RULES.md D1584) Holds a run of its whole graph begun
    /// and not ended, as a copy that replayed its definition does until
    /// the run that follows it ends.
    pub fn begin_run(&self) {
        self.inner.run.begun();
    }

    /// \[DESIGN\] (RULES.md D1584) None if it applied no run of its whole
    /// graph, else whether the last it began ended (`WholeRun`).
    pub fn whole_run(&self) -> Option<bool> {
        self.inner.run.state()
    }

    /// Makes it wait for a run of the whole graph, as an index built again
    /// of its rows in place of one that lost the stream.
    pub fn await_whole(&self) {
        self.inner.unfollowed.store(true, Release);
    }

    /// Empties the lists of every node on layer 0, as damaged pages would
    /// leave lists the primary never held.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn scramble_lists(&self) {
        let Ok(graph) = read(&self.inner.graph) else { return };
        for id in 0..u32::try_from(graph.len()).unwrap_or(0) {
            graph.set_links_kept(id, 0, &[], None);
        }
    }
}
