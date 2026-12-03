//! \[DESIGN\] An HNSW graph's image in pages, format 1. It is what a
//! checkpoint keeps of the INMEMORY NEIGHBOR GRAPH, so the index is read
//! again, not built again, when the database opens (vector_standard
//! §10.2, R14.6). It is compact, as it is read whole at open. Counts and
//! ids are LEB128 varints. Each neighbour list keeps its order, nearest
//! first, and how many the heuristic kept, so eviction after an open still
//! weighs by distance. An id is written as its signed step from the one
//! before, zigzag coded, so a list of near ids takes a byte or two an id.
//! Vectors are their floats or codes.
//!
//! The stream starts with whether a codec is kept, and its bytes. Then come
//! the sequence of the last delta the image holds (RULES.md D1584), the
//! node count, the entry plus one (0 for none), and the top layer. Then
//! each node gives its row, count, top layer, vector hash, vector or code,
//! and a list per layer. A list is its length, the count the heuristic
//! kept plus one (0 if not known), and its steps.

use std::sync::Arc;

use super::chain::{Reader, Writer, corrupt, put_floats, put_varint};
use super::graph::{Graph, NONE, slot};
use super::measure::Quantizer;
use super::random::MAX_LEVEL;
use crate::error::Result;

/// Writes the image of `graph` as `frozen` holds it to `w`, holding the
/// deltas through `seq` (RULES.md D1584). Its codec's bytes are `bytes`,
/// written by the codec before, as no plug-in is called under the graph's
/// lock.
///
/// # Errors
///
/// The buffer pool's.
pub fn write(graph: &Graph, (bytes, seq): (&[u8], u64), frozen: &Frozen, w: &mut Writer<'_>) -> Result<()> {
    w.put(&header(graph, (bytes, seq), frozen))?;
    let mut buf = vec![0.0_f32; graph.dims];
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for id in 0..u32::try_from(frozen.n).unwrap_or(NONE) {
        out.clear();
        node(graph, (id, frozen), (&mut out, &mut buf), &mut list);
        w.put(&out)?;
    }
    Ok(())
}

/// What an image holds of a graph as of one moment. Its vector, row,
/// hash and level are a node's for good, so the rest of a node, its lists,
/// is read as some writer left it.
pub struct Frozen {
    /// The nodes written. The count is read once, so the nodes written are
    /// those it counts though a list beside it names one appended since.
    n: usize,
    /// The entry.
    entry: u32,
    /// The top layer.
    top: u8,
    /// Each node's count then, or none to read each as it is written.
    counts: Option<Vec<u32>>,
}

impl Frozen {
    /// What `graph` holds now, each count read as it is written, for a
    /// caller that holds its vector hashes as it writes, so none changes.
    pub fn held(graph: &Graph) -> Frozen {
        Frozen { n: graph.len(), entry: graph.entry(), top: graph.top(), counts: None }
    }

    /// What `graph` holds now, its counts among it, for a caller that
    /// holds its vector hashes only as this reads them (`fold.rs`).
    pub fn copied(graph: &Graph) -> Frozen {
        let n = graph.len();
        let counts = (0..u32::try_from(n).unwrap_or(NONE)).map(|id| graph.count_of(id)).collect();
        Frozen { n, entry: graph.entry(), top: graph.top(), counts: Some(counts) }
    }
}

/// The image's first bytes, of the codec's `bytes`, the sequence `seq`
/// of the last delta it holds, and the node count, the entry and the top
/// layer of `frozen`.
fn header(graph: &Graph, (bytes, seq): (&[u8], u64), frozen: &Frozen) -> Vec<u8> {
    let mut out = Vec::new();
    if graph.codec().is_some() {
        out.push(1);
        put_varint(&mut out, u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        out.extend_from_slice(bytes);
    } else {
        out.push(0);
    }
    put_varint(&mut out, seq);
    put_varint(&mut out, u64::try_from(frozen.n).unwrap_or(u64::MAX));
    put_varint(&mut out, if frozen.entry == NONE { 0 } else { u64::from(frozen.entry).saturating_add(1) });
    out.push(frozen.top);
    out
}

/// Node `id`'s part of the image of `frozen`, appended to `out`. A list
/// is read into `list` once, so its length and ids agree though a writer
/// changes it beside, and an id of a node past the `n` written is left out.
fn node(graph: &Graph, (id, frozen): (u32, &Frozen), (out, buf): (&mut Vec<u8>, &mut [f32]), list: &mut Vec<u32>) {
    let n = frozen.n;
    put_varint(out, graph.row(id));
    let count = frozen.counts.as_ref().and_then(|counts| counts.get(slot(id)).copied()).unwrap_or_else(|| graph.count_of(id));
    put_varint(out, u64::from(count));
    let level = graph.level(id).unwrap_or(0);
    out.push(level);
    out.extend_from_slice(&graph.hash(id).to_le_bytes());
    match graph.code(id) {
        Some(code) => out.extend_from_slice(&code),
        None => put_floats(out, graph.vector(id, (&mut Vec::new(), buf))),
    }
    for l in 0..=level {
        list.clear();
        list.extend(graph.links(id, l).filter(|e| slot(*e) < n));
        put_varint(out, u64::try_from(list.len()).unwrap_or(0));
        let kept = graph.kept(id, l).map(|k| k.min(list.len()));
        put_varint(out, kept.map_or(0, |k| u64::try_from(k).unwrap_or(0).saturating_add(1)));
        let mut before = 0_u32;
        for &e in list.iter() {
            put_varint(out, step(before, e));
            before = e;
        }
    }
}

/// The zigzag code of the signed step from `before` to `n`. A step up of
/// d is 2d, and a step down of d is 2d - 1.
fn step(before: u32, n: u32) -> u64 {
    match n.checked_sub(before) {
        Some(up) => u64::from(up).saturating_mul(2),
        None => u64::from(before.saturating_sub(n)).saturating_mul(2).saturating_sub(1),
    }
}

/// The id a zigzag `code` steps to from `before`, if it is a u32.
fn stepped(before: u32, code: u64) -> Option<u32> {
    let size = u32::try_from(code.div_ceil(2)).ok()?;
    if code.is_multiple_of(2) { before.checked_add(size) } else { before.checked_sub(size) }
}

/// What reading an image needs besides its pages.
pub struct Shape<'a> {
    /// Each vector's dimensions.
    pub dims: usize,
    /// M and M0.
    pub m: (usize, usize),
    /// The quantizer that reads a kept codec, if the index has one.
    pub quantizer: Option<&'a Arc<dyn Quantizer>>,
}

/// The graph whose image `r` reads, and the sequence of its last delta,
/// each node's bytes reserved by `reserve` as it is read.
///
/// # Errors
///
/// The buffer pool's, SQLCODE -916 for a malformed image, and `reserve`'s.
pub fn read(r: &mut Reader<'_>, shape: &Shape<'_>, reserve: &mut dyn FnMut(usize) -> Result<()>) -> Result<(Graph, u64)> {
    let codec = match (r.u8()?, shape.quantizer) {
        (0, _) => None,
        (1, Some(quantizer)) => {
            let mut bytes = vec![0_u8; usize::try_from(r.varint()?).map_err(|_| corrupt("a codec is too long"))?];
            r.bytes(&mut bytes)?;
            Some(quantizer.read(&bytes, shape.dims)?)
        }
        (_, _) => return Err(corrupt("its codec is unknown or its quantizer is missing")),
    };
    let mut graph = Graph::new(shape.dims, shape.m, codec);
    let seq = r.varint()?;
    let n = u32::try_from(r.varint()?).ok().filter(|n| *n < NONE).ok_or_else(|| corrupt("it holds too many nodes"))?;
    let entry = r.varint()?;
    let top = r.u8()?;
    let mut floats = vec![0.0_f32; shape.dims];
    let mut code = graph.code_bytes().map(|b| vec![0_u8; b]).unwrap_or_default();
    let mut list = Vec::new();
    for _ in 0..n {
        let level = read_node(r, &mut graph, (&mut floats, &mut code), (&mut list, n))?;
        reserve(graph.node_bytes(level))?;
    }
    let entry = if entry == 0 { NONE } else { u32::try_from(entry.saturating_sub(1)).unwrap_or(NONE) };
    if (entry == NONE) != (n == 0) || (entry != NONE && entry >= n) || top > MAX_LEVEL {
        return Err(corrupt("its entry or top layer is out of range"));
    }
    graph.set_entry(entry, top);
    graph.recount();
    Ok((graph, seq))
}

/// Reads one node into `graph`, of `n`, its lists read into `list`. Gives
/// its top layer.
fn read_node(
    r: &mut Reader<'_>,
    graph: &mut Graph,
    (floats, code): (&mut [f32], &mut [u8]),
    (list, n): (&mut Vec<u32>, u32),
) -> Result<u8> {
    let row = r.varint()?;
    let count = u32::try_from(r.varint()?).map_err(|_| corrupt("a count is too large"))?;
    let level = r.u8()?;
    if level > MAX_LEVEL {
        return Err(corrupt("a node's layer is out of range"));
    }
    let hash = r.u64()?;
    let id = if graph.code_bytes().is_some() {
        r.bytes(code)?;
        graph.push_code((row, hash, count), level, code, floats)
    } else {
        r.floats(floats)?;
        graph.push((row, hash, count), level, floats)
    };
    for l in 0..=level {
        let len = usize::try_from(r.varint()?).ok().filter(|len| *len <= graph.most(l)).ok_or_else(|| corrupt("a list is too long"))?;
        let kept = match r.varint()? {
            0 => None,
            k => Some(usize::try_from(k.saturating_sub(1)).ok().filter(|k| *k <= len).ok_or_else(|| corrupt("a kept count is too large"))?),
        };
        list.clear();
        let mut before = 0_u32;
        for _ in 0..len {
            before = stepped(before, r.varint()?).filter(|next| *next < n).ok_or_else(|| corrupt("a neighbour names no node"))?;
            list.push(before);
        }
        graph.set_links_kept(id, l, list, kept);
    }
    Ok(level)
}
