//! Tests of an HNSW graph's fingerprint (RULES.md D1584). It is the same
//! of a graph built twice alike and of its pages opened again, and differs
//! where the copies on a group's members would: rows inserted in another
//! order, and a row inserted and removed, as a transaction rolled back is
//! on the primary alone.

use super::*;
use crate::engine::hnsw::graph::{Graph, Store, slot};

/// An index of `rows` of `flat`, inserted in that order.
fn of(flat: &[f32], dims: usize, rows: &[usize]) -> (Hnsw, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    for &i in rows {
        hnsw.insert(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
    }
    (hnsw, budget)
}

/// Verifies: [DESIGN] RULES.md D1584. Two graphs of the same rows inserted
/// in the same order have one fingerprint, and so has the graph's pages
/// opened again. The same rows inserted last first make another graph, so
/// copies replaying their rows in other orders differ. A row inserted and
/// removed leaves the graph another than one never given it. An empty
/// graph's is the same each time.
#[test]
fn a_fingerprint_is_the_graphs_whatever_its_numbering() {
    let dims = 8;
    let flat = clustered(800, dims, 8, 101);
    let forward: Vec<usize> = (0..800).collect();
    let backward: Vec<usize> = (0..800).rev().collect();
    let (one, budget) = of(&flat, dims, &forward);
    let (two, _) = of(&flat, dims, &forward);
    assert_eq!(one.fingerprint().unwrap(), two.fingerprint().unwrap());
    one.save().unwrap();
    let (pool, file) = log::pages(&one);
    let again = Hnsw::open(pool, (file, one.meta()), &config(dims), (euclidean(), None), &budget).unwrap();
    assert_eq!(again.fingerprint().unwrap(), one.fingerprint().unwrap(), "opened again");
    assert_ne!(of(&flat, dims, &backward).0.fingerprint().unwrap(), one.fingerprint().unwrap(), "another order");
    let (rolled, _) = of(&flat, dims, &forward[..400]);
    let (never, _) = of(&flat, dims, &forward[..400]);
    rolled.insert(flat.chunks_exact(dims).nth(500).unwrap(), row(500)).unwrap();
    rolled.remove(flat.chunks_exact(dims).nth(500).unwrap(), row(500)).unwrap();
    assert_ne!(rolled.fingerprint().unwrap(), never.fingerprint().unwrap(), "a row rolled back");
    assert_eq!(of(&flat, dims, &[]).0.fingerprint().unwrap(), of(&flat, dims, &[]).0.fingerprint().unwrap());
}

/// `graph` with its nodes numbered last first, each node's links, entry
/// and top the same.
fn renumbered(graph: &Graph) -> Graph {
    let len = u32::try_from(graph.len()).unwrap();
    let new_id = |id: u32| len.checked_sub(1).and_then(|last| last.checked_sub(id)).unwrap();
    let mut out = Graph::new(graph.dims, (graph.m, graph.m0), Store::Full(Vec::new()));
    let mut buf = vec![0.0_f32; graph.dims];
    for old in (0..len).rev() {
        let at = slot(old);
        let named = (graph.rows[at], graph.hashes[at], graph.counts[at]);
        out.push(named, graph.levels[at], graph.vector(old, &mut buf));
    }
    for old in 0..len {
        for level in 0..=graph.levels[slot(old)] {
            let links: Vec<u32> = graph.links(old, level).iter().map(|n| new_id(*n)).collect();
            out.set_links_kept(new_id(old), level, &links, graph.kept(old, level));
        }
    }
    out.entry = new_id(graph.entry);
    out.top = graph.top;
    out
}

/// Verifies: [DESIGN] RULES.md D1584. A graph whose nodes are numbered
/// last first, each linked as before, has the graph's fingerprint, and
/// one link changed makes another.
#[test]
fn a_graph_renumbered_keeps_its_fingerprint() {
    let dims = 8;
    let flat = clustered(400, dims, 6, 103);
    let rows: Vec<usize> = (0..400).collect();
    let (hnsw, _) = of(&flat, dims, &rows);
    let graph = hnsw.inner.graph.read().unwrap();
    let mut other = renumbered(&graph);
    assert_eq!(other.fingerprint(), graph.fingerprint(), "renumbered");
    let last = u32::try_from(other.len()).unwrap().checked_sub(1).unwrap();
    let links: Vec<u32> = other.links(last, 0).iter().copied().skip(1).collect();
    other.set_links_kept(last, 0, &links, None);
    assert_ne!(other.fingerprint(), graph.fingerprint(), "a link changed");
}
