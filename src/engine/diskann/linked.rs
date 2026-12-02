//! \[DESIGN\] (RULES.md D1584) A DiskANN graph's changes as deltas, so a
//! copy that applies them holds the graph that made them and recomputes
//! nothing. Every write of a node is one record's write under its page's
//! latch (`store.rs`), and its delta is pushed under that latch. So each
//! node's deltas are pushed in the order its record was written. A node's
//! whole record is pushed as its vector is written, and its flags, row,
//! count and edges alone as they change. The row map's keys are pushed as
//! they are put and taken, and the meta page's allocation, medoid and
//! counts as it is written, under the allocation lock. The codebook is
//! pushed once trained, and each copy codes its nodes by it.
//!
//! Each delta states what its part now holds, so one applied twice, or
//! over pages written while it was made, holds what it would once. A whole
//! load pushes the deltas of the graph it wrote once it is written, not as
//! it writes, so its pages are written as fast as before.
//!
//! A copy following another's deltas pushes none of its own, and its
//! maintenance consolidates and trains nothing.

use std::sync::Arc;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Release};

use std::ops::Bound::Unbounded;

use super::node::Node;
use super::{Alloc, DiskAnn};
use crate::engine::linked::{Applied, Bytes, LinkSink, corrupt, past_gap, put_varint, step, stepped};
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::sync::{lock_builtin, read};

/// A node's whole record: its id and the record's bytes.
const NODE: u8 = 1;
/// A node's flags, row, count and edges: its id, then each, the edges as
/// their count and steps.
const LINKS: u8 = 2;
/// A row map key put: the key's bytes and its node.
const MAP: u8 = 3;
/// A row map key taken: the key's bytes and its node.
const UNMAP: u8 = 4;
/// The meta page's next node, free list head, medoid, and live and dead
/// counts.
const META: u8 = 5;
/// The codebook trained: its bytes.
const BOOK: u8 = 6;
/// The graph emptied, as a run of the whole graph begins.
const RESET: u8 = 7;
/// A run of the whole graph ended (`WholeRun`). Nothing else.
const ENDED: u8 = 8;

/// The bytes of a row map key.
const KEY: usize = 16;

/// The delta of node `id`'s whole record, `record`.
pub(super) fn node(id: u32, record: &[u8]) -> Vec<u8> {
    let mut d = vec![NODE];
    put_varint(&mut d, u64::from(id));
    d.extend_from_slice(record);
    d
}

/// The delta of node `id`'s flags, row, count and edges, as `n` holds.
pub(super) fn links(id: u32, n: &Node) -> Vec<u8> {
    let mut d = vec![LINKS];
    put_varint(&mut d, u64::from(id));
    d.push(n.flags);
    put_varint(&mut d, n.row);
    put_varint(&mut d, u64::from(n.count));
    put_varint(&mut d, u64::try_from(n.neighbours.len()).unwrap_or(0));
    let mut before = 0_u32;
    for &e in &n.neighbours {
        put_varint(&mut d, step(before, e));
        before = e;
    }
    d
}

/// The delta of key `k` put for node `id` if `put`, else taken.
pub(super) fn keyed(k: &[u8; KEY], id: u32, put: bool) -> Vec<u8> {
    let mut d = vec![if put { MAP } else { UNMAP }];
    d.extend_from_slice(k);
    put_varint(&mut d, u64::from(id));
    d
}

/// The delta of the meta page's allocation `alloc`, and the medoid and
/// counts now.
pub(super) fn meta(index: &DiskAnn, alloc: Alloc) -> Vec<u8> {
    let i = &index.inner;
    let mut d = vec![META];
    for value in
        [u64::from(alloc.next), u64::from(alloc.free), u64::from(i.medoid.load(Acquire)), i.live.load(Acquire), i.dead.load(Acquire)]
    {
        put_varint(&mut d, value);
    }
    d
}

/// The delta of the codebook of `bytes`.
pub(super) fn book(bytes: &[u8]) -> Vec<u8> {
    let mut d = vec![BOOK];
    d.extend_from_slice(bytes);
    d
}

/// The next varint of `b` as a `u32`.
fn word(b: &mut Bytes<'_>) -> Result<u32> {
    u32::try_from(b.varint()?).map_err(|_| corrupt("a DiskANN delta's number is out of range"))
}

/// The row map key and node a map or unmap delta names, next in `b`.
fn mapping(b: &mut Bytes<'_>) -> Result<([u8; KEY], u32)> {
    let k: [u8; KEY] = b.take(KEY)?.try_into().map_err(|_| corrupt("a row map key is cut short"))?;
    Ok((k, word(b)?))
}

impl DiskAnn {
    /// Whether the index pushes deltas of its changes: it follows no other
    /// copy and is not in a whole load.
    pub(super) fn pushes(&self) -> bool {
        let i = &self.inner;
        !(i.following.load(Acquire) || i.loading.load(Acquire) || i.applying.load(Acquire))
    }

    /// Pushes `delta`, if the index pushes deltas.
    pub(super) fn push(&self, delta: &[u8]) {
        if self.pushes() {
            self.inner.deltas.push(delta);
        }
    }

    /// Hands the deltas pushed to the sink, numbered on from the last. The
    /// logging lock is held throughout, so runs go in the queue's order.
    /// The meta page is written with the sequence, with no delta of its
    /// own, so the page a checkpoint writes counts every delta logged
    /// before it, which a replay from it never meets.
    ///
    /// # Errors
    ///
    /// The sink's. The changes are made, so the database stops taking
    /// changes. The buffer pool's.
    pub(super) fn log_pending(&self) -> Result<()> {
        let inner = &*self.inner;
        let _logging = lock_builtin(&inner.logging);
        let (n, run) = inner.deltas.take();
        if n == 0 {
            return Ok(());
        }
        let first = inner.seq.fetch_add(n, AcqRel).saturating_add(1);
        let sink = read(&inner.sink)?.clone();
        let taken = sink.map_or(Ok(()), |sink| sink.take(first, &run));
        taken.and(self.write_meta(*lock_builtin(&inner.alloc), false))
    }

    /// Gives the index `sink`, which takes its deltas from now on, or none.
    /// If `whole`, the sink's first run is the whole graph, as `log_whole`
    /// says, and no delta pushed before it reaches the sink.
    ///
    /// # Errors
    ///
    /// A poisoned lock. As `log_whole`.
    pub fn link_to(&self, sink: Option<Arc<dyn LinkSink>>, whole: bool) -> Result<()> {
        let inner = &*self.inner;
        let logging = lock_builtin(&inner.logging);
        let mut pending = inner.deltas.hold();
        let whole = whole && sink.is_some() && self.pushes();
        if whole {
            pending.clear();
            pending.push(&[RESET]);
        }
        *crate::sync::write(&inner.sink)? = sink;
        drop((pending, logging));
        if whole { self.log_whole() } else { Ok(()) }
    }

    /// \[DESIGN\] (RULES.md D1584) Has the copy, built again of its rows
    /// once it lost the stream, pass over every run until one of the whole.
    pub fn await_whole(&self) {
        self.inner.lost.store(true, Release);
    }

    /// Whether the copy waits for a run of the whole (`await_whole`).
    pub fn awaits_whole(&self) -> bool {
        self.inner.lost.load(Acquire)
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

    /// \[DESIGN\] (RULES.md D1584) Makes the index follow another copy's
    /// deltas, or stop.
    pub fn follow(&self, following: bool) {
        self.inner.following.store(following, Release);
    }

    /// Whether the index follows another copy's deltas.
    pub fn following(&self) -> bool {
        self.inner.following.load(Acquire)
    }

    /// Node `id`'s record as its page holds it, into `out`.
    #[cfg(test)]
    pub(super) fn record_bytes(&self, id: u32, out: &mut Vec<u8>) -> Result<()> {
        let (page, offset) = self.locate(id)?;
        let content = self.inner.pool.read(self.inner.file, page)?;
        let end = offset.saturating_add(self.inner.shape.record);
        out.clear();
        out.extend_from_slice(content.get(offset..end).ok_or_else(|| corrupt("a DiskANN node is past its page"))?);
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1584) Applies the run `deltas`, numbered from
    /// `first`, as another copy logged them. Those it holds already, by its
    /// sequence, are passed over. The meta page keeps the sequence.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 for a malformed run, or one past a gap in the
    /// sequence. The quantizer's, reading a codebook, and the buffer
    /// pool's.
    pub fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<Applied> {
        let inner = &*self.inner;
        let _logging = lock_builtin(&inner.logging);
        // A run of the whole graph is taken whatever the copy held.
        let whole = Bytes::new(deltas).delta().ok().and_then(|d| d.first().copied()) == Some(RESET);
        // One that lost the stream passes over every run but one of the whole.
        if !whole && inner.lost.load(Acquire) {
            return Ok(Applied::Taken);
        }
        let seq = if whole { first.saturating_sub(1) } else { inner.seq.load(Acquire) };
        if let Some(lost) = past_gap(first, seq, inner.run.state())? {
            inner.lost.store(true, Release);
            return Ok(lost);
        }
        // What it applies it pushes none of, as it is another copy's.
        inner.applying.store(true, Release);
        let applied = self.apply_from(deltas, (first, seq));
        let kept = self.flush_meta();
        inner.applying.store(false, Release);
        if whole && applied.is_ok() {
            inner.lost.store(false, Release);
        }
        applied.and(kept).map(|()| Applied::Taken)
    }

    /// Applies each delta of `deltas`, numbered from `first`, past `seq`.
    fn apply_from(&self, deltas: &[u8], (first, seq): (u64, u64)) -> Result<()> {
        let mut b = Bytes::new(deltas);
        let mut at = first;
        while !b.is_empty() {
            let delta = b.delta()?;
            if at > seq {
                self.apply(delta)?;
                self.inner.seq.store(at, Release);
            }
            at = at.saturating_add(1);
        }
        Ok(())
    }

    /// Applies one delta.
    fn apply(&self, delta: &[u8]) -> Result<()> {
        let mut b = Bytes::new(delta);
        match b.u8()? {
            NODE => {
                let id = word(&mut b)?;
                let mut node = Node::default();
                self.inner.shape.decode(b.take(self.inner.shape.record)?, &mut node)?;
                self.ensure_chunk(id)?;
                let vector = (!node.free()).then(|| node.vector.clone());
                self.modify(id, |n| {
                    *n = node;
                    Ok(true)
                })?;
                if let Some(vector) = vector {
                    self.set_code(id, &vector)?;
                }
            }
            LINKS => self.apply_links(&mut b)?,
            MAP => {
                let (k, id) = mapping(&mut b)?;
                self.map(&k, id)?;
            }
            UNMAP => {
                let (k, id) = mapping(&mut b)?;
                self.unmap(&k, id)?;
            }
            META => self.apply_meta(&mut b)?,
            BOOK => {
                let bytes = b.take(delta.len().saturating_sub(1))?;
                self.adopt_book(bytes)?;
            }
            RESET => {
                self.emptied()?;
                self.inner.run.begun();
            }
            // Noted only once it is known whole.
            ENDED if b.is_empty() => self.inner.run.ended(),
            ENDED => {}
            _ => return Err(corrupt("a DiskANN delta is of no known kind")),
        }
        if b.is_empty() { Ok(()) } else { Err(corrupt("a DiskANN delta is longer than its kind")) }
    }

    /// Applies the flags, row, count and edges `b` holds.
    fn apply_links(&self, b: &mut Bytes<'_>) -> Result<()> {
        let id = word(b)?;
        let flags = b.u8()?;
        let row = b.varint()?;
        let count = word(b)?;
        let n = usize::try_from(b.varint()?)
            .ok()
            .filter(|n| *n <= self.inner.shape.degree)
            .ok_or_else(|| corrupt("a DiskANN list is too long"))?;
        let mut edges = Vec::with_capacity(n);
        let mut before = 0_u32;
        for _ in 0..n {
            before = stepped(before, b.varint()?).ok_or_else(|| corrupt("a DiskANN edge names no node"))?;
            edges.push(before);
        }
        self.ensure_chunk(id)?;
        self.modify(id, |node| {
            (node.flags, node.row, node.count, node.neighbours) = (flags, row, count, edges);
            Ok(true)
        })?;
        Ok(())
    }

    /// Applies the meta page's allocation, medoid and counts `b` holds.
    fn apply_meta(&self, b: &mut Bytes<'_>) -> Result<()> {
        let (next, free, medoid) = (word(b)?, word(b)?, word(b)?);
        let (live, dead) = (b.varint()?, b.varint()?);
        if let Some(last) = next.checked_sub(1) {
            self.ensure_chunk(last)?;
        }
        let mut alloc = lock_builtin(&self.inner.alloc);
        (alloc.next, alloc.free) = (next, free);
        drop(alloc);
        self.inner.medoid.store(medoid, Release);
        self.inner.live.store(live, Release);
        self.inner.dead.store(dead, Release);
        Ok(())
    }

    /// Empties the graph, as a run of the whole graph another copy holds
    /// begins: no node allocated, no medoid, no codebook. The pages of its
    /// nodes and keys are written over as the run fills them, and a key
    /// left of a node it no longer holds finds no row, as `rows` reads the
    /// node's own row and vector.
    fn emptied(&self) -> Result<()> {
        let mut alloc = lock_builtin(&self.inner.alloc);
        (alloc.next, alloc.free) = (0, super::meta::NO_NODE);
        drop(alloc);
        self.inner.medoid.store(super::meta::NO_NODE, Release);
        self.inner.live.store(0, Release);
        self.inner.dead.store(0, Release);
        let mut book = crate::sync::write(&self.inner.book)?;
        (book.codes, book.width) = (None, 0);
        book.bytes.clear();
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1584) Logs the whole graph after the delta
    /// that empties a copy (`link_to`), so a copy that applies the run holds
    /// this graph whatever it held. An index is logged so once built, as the
    /// deltas of its build are logged before the index is. Writers go on
    /// beside it. Each record is read and pushed under its page's latch, and
    /// the keys with the queue held, as writers push theirs, so a change
    /// made meanwhile is pushed after what it changed.
    fn log_whole(&self) -> Result<()> {
        self.push_whole()?;
        self.log_pending()
    }

    /// Pushes `log_whole`'s run.
    fn push_whole(&self) -> Result<()> {
        let inner = &*self.inner;
        let codes = read(&inner.book)?.codes.clone();
        if let Some(codes) = codes {
            inner.deltas.push(&book(&codes.write()));
        }
        let next = lock_builtin(&inner.alloc).next;
        for id in 0..next {
            let (page, offset) = self.locate(id)?;
            let content = inner.pool.read(inner.file, page)?;
            let record = content.get(offset..offset.saturating_add(inner.shape.record));
            inner.deltas.push(&node(id, record.ok_or_else(|| corrupt("a DiskANN node is past its page"))?));
        }
        {
            let mut pending = inner.deltas.hold();
            for entry in inner.rowmap.scan(Unbounded, Unbounded, Direction::Forward) {
                let (k, id) = entry?;
                let k: [u8; KEY] = k.try_into().map_err(|_| corrupt("a row map key is not a key"))?;
                let id = id.try_into().map(u32::from_le_bytes).map_err(|_| corrupt("a row map entry is not a node"))?;
                pending.push(&keyed(&k, id, true));
            }
        }
        let alloc = lock_builtin(&inner.alloc);
        inner.deltas.push(&meta(self, *alloc));
        inner.deltas.push(&[ENDED]);
        Ok(())
    }

    /// Writes the meta page, which a checkpoint makes durable, and logs its
    /// delta (`log_pending`).
    ///
    /// # Errors
    ///
    /// The buffer pool's.
    pub fn flush(&self) -> Result<()> {
        let alloc = lock_builtin(&self.inner.alloc);
        self.write_meta(*alloc, true)?;
        drop(alloc);
        self.log_pending()
    }

    /// Writes the meta page as a run applied leaves it, its sequence
    /// with it. A copy applying a run pushes no delta of it.
    fn flush_meta(&self) -> Result<()> {
        let alloc = lock_builtin(&self.inner.alloc);
        self.write_meta(*alloc, true)
    }
}
