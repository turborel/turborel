//! \[DESIGN\] HNSW changes and their log. An insert's search and
//! neighbour selection run with no lock held (R-ERR-4). Its node is then
//! appended under the lock of the graph's vector hashes, which one change
//! of the nodes holds at a time, and its lists and back edges are written
//! each under its node's lock, beside other inserts (RULES.md D1567). Each
//! change's deltas are pushed as it is made, under the same locks, and
//! logged once the insert or remove is done (`linked.rs`, RULES.md D1584).
//! The change cannot fail once begun, as its memory was reserved before
//! and room for its node made. A log that cannot be written once the change
//! is made fails the statement, and the database stops taking changes.
//!
//! Opening reads the image, then applies the log's deltas over it, and
//! recomputes nothing. A record cut short at the log's end, which a
//! checkpoint taken during an append may hold, is dropped and cut off. The
//! database's log holds its deltas too, which recovery applies again.

use std::sync::Arc;

use super::chain::{Reader as ChainReader, Tail, corrupt};
use std::mem::take;

use super::graph::{Graph, NONE};
use super::image::{self, Shape};
use super::insert::{Build, plan, reselect};
use super::linked;
use super::measure::Codec;
use super::nodes::Words;
use super::random::{level_of, vector_hash};
use super::scratch::Scratch;
use super::view::{Halt, Owned, Shared, TRIES, contended};
use super::{Config, Hnsw, Inner, Parts, Quantizer, read_meta, validate};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::error::{Code, Result, SqlError};
use crate::memory::{MemoryBudget, Reservation};
use crate::sync::{lock, read, write};
use crate::vector::kernels::squared_norm;

use super::measure::Metric;

/// \[DESIGN\] The bytes the graph's reservation grows by at once, so a
/// node's insert seldom asks the budget.
pub const MEMORY_STEP: usize = 1 << 20;

/// Counts `bytes` more of `memory`, growing its reservation a step past
/// them if needed.
///
/// # Errors
///
/// SQLCODE -918 if the budget refuses.
pub fn grow(memory: &mut (Reservation, usize), bytes: usize) -> Result<()> {
    let need = memory.1.saturating_add(bytes);
    if need > memory.0.bytes() {
        memory.0.resize(need.saturating_add(MEMORY_STEP))?;
    }
    memory.1 = need;
    Ok(())
}

impl Inner {
    /// How insertions choose neighbours now.
    pub(super) fn build(&self) -> Build {
        use std::sync::atomic::Ordering::Relaxed;
        Build {
            ef_construction: self.tuning.ef_construction.load(Relaxed),
            extend: self.tuning.extend.load(Relaxed),
            keep_pruned: self.tuning.keep_pruned.load(Relaxed),
            m: self.m,
            m0: self.m.saturating_mul(2),
        }
    }

    /// Inserts `(vector, row)` into `graph`, one that nothing else sees, as
    /// a load or a replay builds. An entry already there is counted once
    /// more. Gives the bytes of the node added, if one was.
    pub(super) fn insert_owned(&self, graph: &mut Graph, (vector, hash, row): (&[f32], u64, u64)) -> Option<usize> {
        if let Some(id) = graph.find(hash, row, vector) {
            graph.count(id, true);
            graph.changed();
            return None;
        }
        let level = level_of(self.seed, row, hash, self.m);
        let build = self.build();
        let mut s = self.scratch.take();
        stored(graph.codec(), vector, &mut s);
        let query = take(&mut s.query);
        let mut src = Owned::new(graph, take(&mut s.owned));
        // A direct read never halts, as it takes no lock and sees no epoch.
        let _ = plan(&mut src, &self.metric, (&query, level), &build, &mut s);
        s.owned = src.done();
        let id = graph.publish((row, hash, level), vector, &mut s);
        let over = take(&mut s.over);
        for &(e, at) in &over {
            let mut again = Owned::new(graph, take(&mut s.owned));
            let chosen = reselect(&mut again, &self.metric, (e, at, id), &build, &mut s);
            s.owned = again.done();
            if chosen.is_ok() {
                graph.apply((e, at, id), (None, None), &mut s);
            }
        }
        (s.query, s.over) = (query, over);
        self.scratch.give(s);
        Some(graph.node_bytes(level))
    }

    /// Plans the insert of a node of `vector` and layer `level` with no
    /// lock held, into `s.plan`. Gives the epoch it read and the entry it
    /// searched from, or none if it must start again.
    fn planned(&self, vector: &[f32], level: u8, s: &mut Scratch) -> Result<Option<(u64, u32)>> {
        let mut src = Shared::new(&self.graph, take(&mut s.hop))?;
        let epoch = src.epoch;
        stored(src.codec(), vector, s);
        let query = take(&mut s.query);
        let planned = plan(&mut src, &self.metric, (&query, level), &self.build(), s);
        s.query = query;
        s.hop = src.done();
        match planned {
            Ok(entry) => Ok(Some((epoch, entry))),
            Err(Halt::Moved) => Ok(None),
            Err(Halt::Failed(error)) => Err(error),
        }
    }

    /// Chooses node `e`'s list on `level` again with `new` among the
    /// candidates, as its back edge did not fit. The list is computed with
    /// no lock held and written only if it is still as read. Else it is
    /// computed again, until it is written, under the graph's read lock and
    /// `e`'s own lock alone, beside writers of other lists. A back edge is the way searches
    /// reach `new`, so none is dropped. Each try lost is another writer's
    /// change of the list made, so the writers as a whole make progress.
    /// Maintenance swaps in no graph while a writer is past the fence
    /// (`fence.rs`), so the graph is not renumbered under a back edge. Were
    /// it, `new` would be in the repaired graph as its copy found it.
    fn back_edge(&self, (e, level, new): (u32, u8, u32), s: &mut Scratch) -> Result<()> {
        let build = self.build();
        loop {
            let mut src = Shared::new(&self.graph, take(&mut s.hop))?;
            let epoch = src.epoch;
            let chosen = reselect(&mut src, &self.metric, (e, level, new), &build, s);
            s.hop = src.done();
            match chosen {
                Ok(()) => {}
                Err(Halt::Moved) => return Ok(()),
                Err(Halt::Failed(error)) => return Err(error),
            }
            let graph = read(&self.graph)?;
            if graph.epoch != epoch || graph.apply((e, level, new), (Some(&self.stripes), Some(&self.pending)), s) {
                return Ok(());
            }
        }
    }
}

/// What an append of a node did.
enum Added {
    /// The entry was there, and is counted once more.
    Counted,
    /// The graph changed since the insert was planned, so it is planned
    /// again.
    Again,
    /// The arrays have no room, so they are widened and the append tried
    /// again.
    Full,
    /// The node appended and linked.
    Node(u32),
}

/// Whether an insert planned in `epoch` from `entry` must be planned
/// again, as maintenance swapped in another graph, or it searched a graph
/// that was empty and is no longer.
pub(super) fn replanned(graph: &Graph, (epoch, entry): (u64, u32)) -> bool {
    graph.epoch != epoch || (entry == NONE && graph.len() > 0)
}

/// Whether a node of top layer `level`, inserted in `epoch`, tops `graph`,
/// and so is its entry.
pub(super) fn tops(graph: &Graph, epoch: u64, level: u8) -> bool {
    graph.epoch == epoch && graph.top() < level
}

/// The error of a node with no room though room was seen, which the hashes
/// held between rule out.
fn unplaced() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an HNSW node found no room its graph had")
}

/// The vector `vector` stands for once stored by `codec`, in `s.query`,
/// and its code, in `s.code`. Calls the codec, so no lock may be held.
fn stored(codec: Option<&Arc<dyn Codec>>, vector: &[f32], s: &mut Scratch) {
    s.query.clear();
    s.code.clear();
    match codec {
        None => s.query.extend_from_slice(vector),
        Some(codec) => {
            s.code.resize(codec.code_bytes(), 0);
            codec.encode(vector, &mut s.code);
            s.query.resize(vector.len(), 0.0);
            codec.decode(&s.code, &mut s.query);
        }
    }
}

impl Hnsw {
    /// Adds one entry of `row` under `vector`. Its lists are chosen with
    /// no lock held (R-ERR-4). Then the log record is appended and the node
    /// appended under the lock of the graph's hashes, so the log's order is
    /// the nodes', and its lists written each under its node's lock
    /// (RULES.md D1567).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a vector of the wrong length, a metric giving no
    /// finite distance, an entry inserted 2^32 - 1 times, or an index that
    /// maintenance kept renumbering. SQLCODE -918 if the budget refuses its
    /// memory. The buffer pool's. A failed insert adds nothing.
    pub fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        let inner = &*self.inner;
        inner.metric.check(vector, inner.dims)?;
        let _writing = inner.fence.pass()?;
        let hash = vector_hash(vector);
        let mut s = inner.scratch.take();
        let done = (|| {
            for _ in 0..TRIES {
                if self.try_insert(vector, (hash, row), &mut s)? {
                    return Ok(());
                }
            }
            Err(contended())
        })();
        inner.scratch.give(s);
        // Each change made is logged, though a later one failed. An entry
        // whose changes the log refused is taken out again, so the insert
        // leaves none, and its deltas wait for the next to log them.
        let logged = self.flush();
        if done.is_ok() && logged.is_err() {
            self.uncount(vector, (hash, row))?;
        }
        done.and(logged)
    }

    /// One try of `insert`. Gives whether it was done, or must start again.
    fn try_insert(&self, vector: &[f32], (hash, row): (u64, u64), s: &mut Scratch) -> Result<bool> {
        let inner = &*self.inner;
        let level = level_of(inner.seed, row, hash, inner.m);
        let held = read(&inner.graph)?.find(hash, row, vector).is_some();
        let planned = if held { None } else { inner.planned(vector, level, s)? };
        let added = loop {
            match self.appended(vector, (hash, row, level), planned, s)? {
                Added::Full => self.widen(level)?,
                Added::Counted => return Ok(true),
                Added::Again => return Ok(false),
                Added::Node(id) => break id,
            }
        };
        if let Some((epoch, _)) = planned {
            self.topped((added, level), epoch)?;
        }
        let over = take(&mut s.over);
        let linked = over.iter().try_for_each(|(e, at)| inner.back_edge((*e, *at, added), s));
        s.over = over;
        linked.map(|()| true)
    }

    /// Appends the node of `vector`, of `hash`, `row` and top layer `level`,
    /// as `planned`, and links it, its log record appended first, all under
    /// the graph's read lock. The lists are left to the back edges.
    fn appended(&self, vector: &[f32], (hash, row, level): (u64, u64, u8), planned: Option<(u64, u32)>, s: &mut Scratch) -> Result<Added> {
        let inner = &*self.inner;
        let graph = read(&inner.graph)?;
        let id = {
            let mut hashes = graph.hashes();
            if let Some(id) = graph.find_in(&hashes, (hash, row), vector) {
                return self.count_up(&graph, id).map(|()| Added::Counted);
            }
            let Some((epoch, entry)) = planned else { return Ok(Added::Again) };
            if replanned(&graph, (epoch, entry)) {
                return Ok(Added::Again);
            }
            if !graph.room(level) {
                return Ok(Added::Full);
            }
            grow(&mut *lock(&inner.memory)?, graph.node_bytes(level))?;
            let code = take(&mut s.code);
            let words = if graph.codec().is_some() { Words::Code(&code) } else { Words::Floats(vector) };
            // Held across the append, so the node's delta comes before any
            // list naming it (RULES.md D1584).
            let mut pending = inner.pending.hold();
            let id = graph.append(&mut hashes, ((row, hash, 1), level), (words, squared_norm(&s.query)));
            s.code = code;
            let id = id.ok_or_else(unplaced)?;
            pending.push(&linked::node(&graph, id, &mut s.query));
            id
        };
        graph.link_new(id, (Some(&inner.stripes), Some(&inner.pending)), s);
        Ok(Added::Node(id))
    }

    /// Widens the graph's arrays, under its write lock, if a node of top
    /// layer `level` still has no room.
    fn widen(&self, level: u8) -> Result<()> {
        let mut graph = write(&self.inner.graph)?;
        if !graph.room(level) {
            graph.widen(level);
        }
        Ok(())
    }

    /// Makes node `id` of top layer `level` the entry, under the graph's
    /// write lock, if it tops the graph of `epoch` once its lists are in.
    fn topped(&self, (id, level): (u32, u8), epoch: u64) -> Result<()> {
        if read(&self.inner.graph)?.top() >= level {
            return Ok(());
        }
        let graph = write(&self.inner.graph)?;
        if tops(&graph, epoch, level) {
            graph.set_entry(id, level);
            self.inner.pending.push(&linked::entry(&graph));
            graph.changed();
        }
        Ok(())
    }

    /// Counts node `id` of `graph` once more, its delta pushed. The
    /// graph's hashes are held.
    fn count_up(&self, graph: &Graph, id: u32) -> Result<()> {
        if graph.count_of(id) == u32::MAX {
            return Err(SqlError::new(Code::Api, "[DESIGN] an HNSW entry is inserted too many times"));
        }
        graph.count(id, true);
        self.inner.pending.push(&linked::count(graph, id));
        graph.changed();
        Ok(())
    }

    /// Takes back one entry of `row` under `vector`, if there is one. Its
    /// node is a tombstone once none is left.
    ///
    /// # Errors
    ///
    /// The buffer pool's. A failed remove takes back nothing.
    pub fn remove(&self, vector: &[f32], row: u64) -> Result<()> {
        let inner = &*self.inner;
        let hash = vector_hash(vector);
        let _writing = inner.fence.pass()?;
        let graph = read(&inner.graph)?;
        let hashes = graph.hashes();
        let Some(id) = graph.find_in(&hashes, (hash, row), vector).filter(|id| graph.is_live(*id)) else { return Ok(()) };
        graph.count(id, false);
        inner.pending.push(&linked::count(&graph, id));
        graph.changed();
        drop(hashes);
        drop(graph);
        self.flush()
    }

    /// Lowers the count of the entry of `vector`, of `hash`, for `row`, as
    /// `remove`, its delta left to the next flush.
    fn uncount(&self, vector: &[f32], (hash, row): (u64, u64)) -> Result<()> {
        let inner = &*self.inner;
        let graph = read(&inner.graph)?;
        let hashes = graph.hashes();
        if let Some(id) = graph.find_in(&hashes, (hash, row), vector).filter(|id| graph.is_live(*id)) {
            graph.count(id, false);
            inner.pending.push(&linked::count(&graph, id));
            graph.changed();
        }
        Ok(())
    }

    /// The index whose meta page is `meta`, as it was when its pages were
    /// last written. Its image is read and its log replayed. Its options
    /// that change in place come from `tuning`, and the rest from its pages.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 for malformed pages, or for a metric or quantizer not
    /// the one it was made with. SQLCODE -918 if the budget refuses its
    /// graph. The buffer pool's.
    pub fn open(
        pool: Arc<BufferPool>,
        (file, meta): (FileId, PageId),
        tuning: &Config,
        (metric, quantizer): (Metric, Option<Arc<dyn Quantizer>>),
        budget: &Arc<MemoryBudget>,
    ) -> Result<Hnsw> {
        let m = read_meta(&pool.read(file, meta.0)?)?;
        if m.metric != metric.name() || m.quantizer != quantizer.as_ref().map(|q| q.name()).unwrap_or_default() {
            return Err(corrupt("its metric or quantizer is not the one it was made with"));
        }
        let config = Config { dims: m.dims, m: m.m, seed: m.seed, train_rows: m.train_rows, ..*tuning };
        validate(&config)?;
        let mut memory = (budget.reserve(0, "an HNSW index's graph")?, 0);
        let shape = Shape { dims: m.dims, m: (m.m, m.m.saturating_mul(2)), quantizer: quantizer.as_ref() };
        let (graph, seq) = image::read(&mut ChainReader::new(&pool, file, m.image)?, &shape, &mut |bytes| grow(&mut memory, bytes))?;
        let log = Tail { head: m.log, last: m.log };
        let hnsw = Hnsw::with(Parts {
            pool,
            file,
            meta,
            config,
            metric,
            quantizer,
            graph,
            log,
            image: m.image,
            memory,
            budget: Arc::clone(budget),
        });
        hnsw.inner.seq.store(seq, std::sync::atomic::Ordering::Release);
        hnsw.replay(m.log)?;
        Ok(hnsw)
    }

    /// Replays the log from `head` over the graph read. The graph is taken
    /// out of the index, which nothing else holds yet, so the metric and
    /// codec run with no lock held (R-ERR-4).
    fn replay(&self, head: PageId) -> Result<()> {
        let inner = &*self.inner;
        let mut graph = self.taken()?;
        let replayed = self.replay_into(head, &mut graph);
        let reserved = super::keep::reserve_for(&mut *lock(&inner.memory)?, &graph);
        *write(&inner.graph)? = graph;
        replayed.and(reserved)
    }

    /// The graph, taken out of the index, an empty one left in its place.
    pub(super) fn taken(&self) -> Result<Graph> {
        let inner = &*self.inner;
        let empty = Graph::new(inner.dims, (inner.m, inner.m.saturating_mul(2)), None);
        let mut graph = write(&inner.graph)?;
        graph.nodes().retire();
        Ok(std::mem::replace(&mut *graph, empty))
    }

    /// `replay` over `graph`.
    fn replay_into(&self, head: PageId, graph: &mut Graph) -> Result<()> {
        let inner = &*self.inner;
        let mut r = ChainReader::new(&inner.pool, inner.file, head)?;
        let (mut mark, mut deltas, mut run) = (r.mark(), 0_u64, Vec::new());
        let cut = loop {
            if r.at_end()? {
                break false;
            }
            match self.replay_one(&mut r, graph, &mut run) {
                Ok(n) => {
                    mark = r.mark();
                    deltas = deltas.saturating_add(n);
                }
                Err(error) => {
                    if !r.ended() {
                        return Err(error);
                    }
                    break true;
                }
            }
        };
        let tail = if cut {
            Tail::cut(&inner.pool, inner.file, head, (mark, &r.pages))?
        } else {
            Tail { head, last: r.pages.last().copied().unwrap_or(head) }
        };
        *lock(&inner.log)? = (tail, deltas);
        #[cfg(test)]
        REPLAYED.with(|replayed| replayed.set(replayed.get().saturating_add(deltas)));
        Ok(())
    }

    /// Applies the record `r` is at, a run of deltas (`linked.rs`),
    /// numbers them on, and gives how many it held.
    fn replay_one(&self, r: &mut ChainReader<'_>, graph: &mut Graph, run: &mut Vec<u8>) -> Result<u64> {
        let inner = &*self.inner;
        let n = r.varint()?;
        run.resize(usize::try_from(r.varint()?).map_err(|_| corrupt("a log record is too long"))?, 0);
        r.bytes(run)?;
        let (quantizer, dims) = (inner.quantizer.clone(), inner.dims);
        let codec_of = move |bytes: &[u8]| -> Result<Arc<dyn Codec>> {
            quantizer.as_ref().ok_or_else(|| corrupt("a codec is logged for an index with no quantizer"))?.read(bytes, dims)
        };
        let (applied, followed) = linked::apply_run(graph, run, &codec_of)?;
        if applied != n || !followed {
            return Err(corrupt("a log record's count is not its deltas'"));
        }
        inner.seq.fetch_add(n, std::sync::atomic::Ordering::AcqRel);
        Ok(n)
    }
}

/// The file and pool a log lives in, for its tests.
#[cfg(test)]
pub(super) fn pages(hnsw: &Hnsw) -> (Arc<BufferPool>, FileId) {
    (Arc::clone(&hnsw.inner.pool), hnsw.inner.file)
}

#[cfg(test)]
thread_local! {
    /// The deltas of the log opens on this thread replayed since a test set it,
    /// for the tests of what a checkpoint's fold leaves to replay
    /// (RULES.md D2753).
    pub(super) static REPLAYED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
