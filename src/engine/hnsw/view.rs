//! \[DESIGN\] How searches and insertions read the graph. The metric, the
//! codec and a search's filter are plug-in calls, and no lock of the index
//! may be held across one (RULES.md R-ERR-4). A filter evaluates rows of a
//! table, and may reach the index again. So a read of the shared graph
//! (`Shared`) takes the graph's read lock only to find its nodes' arrays,
//! its entry and its epoch, and then reads the arrays a hop at a time with
//! no lock at all (RULES.md D1567). Their words are atomics that writers
//! change in place (`nodes.rs`).
//!
//! Node ids are stable while the graph grows, as nodes are only appended.
//! Arrays that fill are copied into larger ones, and the old are retired.
//! A read that finds the arrays it holds retired finds the graph's new
//! ones, so it sees what was written since. Maintenance alone renumbers
//! the nodes, swapping in a graph of a new epoch. A shared read that finds
//! the epoch changed stops with `Halt::Moved`, and its caller starts
//! again, a bounded number of times.
//!
//! A graph nothing else sees yet, as one being loaded, replayed or
//! repaired, is read directly (`Owned`), with no lock and no copy.

use std::sync::{Arc, RwLock};

use super::graph::Graph;
use super::measure::Codec;
use super::nodes::Nodes;
use super::scored::Gauge;
use super::scratch::Visited;
use crate::error::{Code, SqlError};
use crate::sync::read;

/// \[DESIGN\] The tries of a search or change before it gives up, when
/// maintenance keeps renumbering the graph under it or another writer
/// keeps changing a list under it. Maintenance is rare, so a few suffice.
pub const TRIES: u32 = 16;

/// Why a read of the graph stopped.
pub enum Halt {
    /// Maintenance renumbered the graph, so the read starts again.
    Moved,
    /// A failure, such as a poisoned lock.
    Failed(SqlError),
}

impl From<SqlError> for Halt {
    fn from(error: SqlError) -> Halt {
        Halt::Failed(error)
    }
}

/// A read of the graph that may have to start again.
pub type Step<T> = Result<T, Halt>;

/// The error of a change or search tried `TRIES` times.
pub fn contended() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an HNSW index kept changing under a search or change of it")
}

/// What a neighbour gives a hop's callback. It gives its id, its row if
/// it is live, and its distance from the gauge's query.
pub type Each<'a> = dyn FnMut(u32, Option<u64>, f32) + 'a;

/// A graph as searches and insertions read it.
pub trait Source {
    /// Each vector's dimensions.
    fn dims(&self) -> usize;
    /// The entry node and the top layer. The node is `NONE` if the graph
    /// is empty.
    ///
    /// # Errors
    ///
    /// `Halt::Moved` if the graph was renumbered; a poisoned lock.
    fn entry(&mut self) -> Step<(u32, u8)>;
    /// Gives `each` every neighbour of node `at.0` on layer `at.1` that
    /// `visited` has not seen, measured by `gauge`, and marks it.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn hop(&mut self, at: (u32, u8), visited: &mut Visited, gauge: Gauge<'_>, each: &mut Each<'_>) -> Step<()>;
    /// Node `id`'s distance from `gauge`'s query.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn measure(&mut self, id: u32, gauge: Gauge<'_>) -> Step<f32>;
    /// Node `id`'s vector, decoded, into `out`, and its row if it is live.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn node(&mut self, id: u32, out: &mut Vec<f32>) -> Step<Option<u64>>;
    /// The vectors of `ids`, decoded, one after another, into `out`.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn vectors(&mut self, ids: &[u32], out: &mut Vec<f32>) -> Step<()>;
    /// Node `at.0`'s neighbours on layer `at.1`, into `out`, and how many
    /// of the first the heuristic kept, if known.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn links(&mut self, at: (u32, u8), out: &mut Vec<u32>) -> Step<Option<usize>>;
    /// Node `id`'s row, if it is live.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn row(&mut self, id: u32) -> Step<Option<u64>>;
    /// The rows of `ids`, into `out`.
    ///
    /// # Errors
    ///
    /// As `entry`.
    fn rows(&mut self, ids: &[u32], out: &mut Vec<u64>) -> Step<()>;
}

/// Node `id`'s row in `nodes`, if it is live.
#[inline]
fn live_row(nodes: &Nodes, id: u32) -> Option<u64> {
    (nodes.count(id) > 0).then(|| nodes.row(id))
}

/// Node `id`'s vector in `nodes`, its floats read in place (RULES.md
/// D2903) or its code decoded by `codec` into `out`, of `dims` floats;
/// `code` holds the code read.
#[inline]
fn vector_of<'a>(nodes: &'a Nodes, codec: Option<&Arc<dyn Codec>>, id: u32, (code, out): (&mut Vec<u8>, &'a mut Vec<f32>)) -> &'a [f32] {
    match codec {
        None => {
            if let Some(vector) = nodes.vector(id) {
                return vector;
            }
            nodes.floats(id, out);
        }
        Some(codec) => {
            code.clear();
            nodes.extend_code(id, code);
            codec.decode(code, out);
        }
    }
    out
}

/// \[DESIGN\] (RULES.md D2790) Node `id`'s distance in `nodes` from
/// `gauge`'s query. A code is measured by the gauge's measure of codes
/// where it has one, and else decoded by `codec` into `out` and measured
/// by its metric, as full floats are; `code` holds the code read.
#[inline]
fn measured(
    nodes: &Nodes,
    codec: Option<&Arc<dyn Codec>>,
    (id, gauge): (u32, Gauge<'_>),
    (code, out): (&mut Vec<u8>, &mut Vec<f32>),
) -> f32 {
    let norm = nodes.norm(id);
    if let (Some(_), Some(codes)) = (codec, gauge.codes) {
        code.clear();
        nodes.extend_code(id, code);
        return codes.distance(code, norm);
    }
    gauge.metric.between(gauge.probe, (vector_of(nodes, codec, id, (code, out)), norm))
}

/// A graph read directly, one that nothing else sees.
pub struct Owned<'g> {
    graph: &'g Graph,
    buf: Vec<f32>,
    code: Vec<u8>,
}

impl<'g> Owned<'g> {
    /// A read of `graph`.
    pub fn new(graph: &'g Graph, buf: Vec<f32>) -> Owned<'g> {
        let mut buf = buf;
        buf.resize(graph.dims, 0.0);
        Owned { graph, buf, code: Vec::new() }
    }

    /// Its buffer, for the next read.
    pub fn done(self) -> Vec<f32> {
        self.buf
    }
}

impl Source for Owned<'_> {
    fn dims(&self) -> usize {
        self.graph.dims
    }
    fn entry(&mut self) -> Step<(u32, u8)> {
        Ok((self.graph.entry(), self.graph.top()))
    }
    #[inline]
    fn hop(&mut self, (id, level): (u32, u8), visited: &mut Visited, gauge: Gauge<'_>, each: &mut Each<'_>) -> Step<()> {
        let (g, codec) = (self.graph.nodes(), self.graph.codec());
        for e in g.links(id, level) {
            if visited.first(e) {
                each(e, live_row(g, e), measured(g, codec, (e, gauge), (&mut self.code, &mut self.buf)));
            }
        }
        Ok(())
    }
    fn measure(&mut self, id: u32, gauge: Gauge<'_>) -> Step<f32> {
        Ok(measured(self.graph.nodes(), self.graph.codec(), (id, gauge), (&mut self.code, &mut self.buf)))
    }
    fn node(&mut self, id: u32, out: &mut Vec<f32>) -> Step<Option<u64>> {
        let g = self.graph.nodes();
        out.clear();
        out.extend_from_slice(vector_of(g, self.graph.codec(), id, (&mut self.code, &mut self.buf)));
        Ok(live_row(g, id))
    }
    fn vectors(&mut self, ids: &[u32], out: &mut Vec<f32>) -> Step<()> {
        let g = self.graph.nodes();
        out.clear();
        for &id in ids {
            out.extend_from_slice(vector_of(g, self.graph.codec(), id, (&mut self.code, &mut self.buf)));
        }
        Ok(())
    }
    fn links(&mut self, (id, level): (u32, u8), out: &mut Vec<u32>) -> Step<Option<usize>> {
        out.clear();
        out.extend(self.graph.links(id, level));
        Ok(self.graph.kept(id, level))
    }
    fn row(&mut self, id: u32) -> Step<Option<u64>> {
        Ok(live_row(self.graph.nodes(), id))
    }
    fn rows(&mut self, ids: &[u32], out: &mut Vec<u64>) -> Step<()> {
        out.clear();
        out.extend(ids.iter().map(|id| self.graph.row(*id)));
        Ok(())
    }
}

/// A shared read's buffers, kept for the next read.
#[derive(Default)]
pub struct Hop {
    decoded: Vec<f32>,
    code: Vec<u8>,
}

/// The shared graph, its nodes' arrays read with no lock.
pub struct Shared<'a> {
    lock: &'a RwLock<Graph>,
    /// The arrays read, the graph's when last looked at.
    nodes: Arc<Nodes>,
    /// The epoch the read began in.
    pub epoch: u64,
    /// The codec of that epoch's graph, if it keeps codes.
    codec: Option<Arc<dyn Codec>>,
    dims: usize,
    hop: Hop,
}

impl<'a> Shared<'a> {
    /// A read of the graph behind `lock`, its buffers kept in `hop`.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn new(lock: &'a RwLock<Graph>, hop: Hop) -> Result<Shared<'a>, SqlError> {
        let g = read(lock)?;
        let (codec, nodes) = (g.codec().cloned(), Arc::clone(g.nodes()));
        let (epoch, dims) = (g.epoch, g.dims);
        drop(g);
        let mut hop = hop;
        hop.decoded.resize(dims, 0.0);
        Ok(Shared { lock, nodes, epoch, codec, dims, hop })
    }

    /// Its buffers, for the next read.
    pub fn done(self) -> Hop {
        self.hop
    }

    /// The codec of the epoch read, if the graph keeps codes.
    pub fn codec(&self) -> Option<&Arc<dyn Codec>> {
        self.codec.as_ref()
    }

    /// The graph, read, if it is still of the epoch begun in.
    fn graph(&self) -> Step<std::sync::RwLockReadGuard<'a, Graph>> {
        let g = read(self.lock)?;
        if g.epoch != self.epoch {
            return Err(Halt::Moved);
        }
        Ok(g)
    }

    /// The arrays to read, the graph's new ones if those held are retired.
    #[inline]
    fn fresh(&mut self) -> Step<()> {
        if self.nodes.is_retired() {
            let nodes = Arc::clone(self.graph()?.nodes());
            self.nodes = nodes;
        }
        Ok(())
    }
}

impl Source for Shared<'_> {
    fn dims(&self) -> usize {
        self.dims
    }
    fn entry(&mut self) -> Step<(u32, u8)> {
        let g = self.graph()?;
        let (entry, top) = (g.entry(), g.top());
        if !Arc::ptr_eq(g.nodes(), &self.nodes) {
            self.nodes = Arc::clone(g.nodes());
        }
        Ok((entry, top))
    }
    #[inline]
    fn hop(&mut self, (id, level): (u32, u8), visited: &mut Visited, gauge: Gauge<'_>, each: &mut Each<'_>) -> Step<()> {
        self.fresh()?;
        let Shared { nodes, codec, hop, .. } = self;
        for e in nodes.links(id, level) {
            if visited.first(e) {
                each(e, live_row(nodes, e), measured(nodes, codec.as_ref(), (e, gauge), (&mut hop.code, &mut hop.decoded)));
            }
        }
        Ok(())
    }
    fn measure(&mut self, id: u32, gauge: Gauge<'_>) -> Step<f32> {
        self.fresh()?;
        let Shared { nodes, codec, hop, .. } = self;
        Ok(measured(nodes, codec.as_ref(), (id, gauge), (&mut hop.code, &mut hop.decoded)))
    }
    fn node(&mut self, id: u32, out: &mut Vec<f32>) -> Step<Option<u64>> {
        self.fresh()?;
        let Shared { nodes, codec, hop, .. } = self;
        out.clear();
        out.extend_from_slice(vector_of(nodes, codec.as_ref(), id, (&mut hop.code, &mut hop.decoded)));
        Ok(live_row(nodes, id))
    }
    fn vectors(&mut self, ids: &[u32], out: &mut Vec<f32>) -> Step<()> {
        self.fresh()?;
        let Shared { nodes, codec, hop, .. } = self;
        out.clear();
        for &id in ids {
            out.extend_from_slice(vector_of(nodes, codec.as_ref(), id, (&mut hop.code, &mut hop.decoded)));
        }
        Ok(())
    }
    fn links(&mut self, (id, level): (u32, u8), out: &mut Vec<u32>) -> Step<Option<usize>> {
        self.fresh()?;
        out.clear();
        out.extend(self.nodes.links(id, level));
        Ok(self.nodes.kept(id, level))
    }
    fn row(&mut self, id: u32) -> Step<Option<u64>> {
        self.fresh()?;
        Ok(live_row(&self.nodes, id))
    }
    fn rows(&mut self, ids: &[u32], out: &mut Vec<u64>) -> Step<()> {
        self.fresh()?;
        out.clear();
        out.extend(ids.iter().map(|id| self.nodes.row(*id)));
        Ok(())
    }
}
