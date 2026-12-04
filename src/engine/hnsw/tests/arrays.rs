//! The arrays an HNSW graph's nodes sit in, reserved ahead and changed in
//! place beside readers (RULES.md D1567). The tests cover an append and its
//! room, a list's writes and the incoming counts they keep, a widening that
//! copies every word and retires the old arrays, a read that moves to the
//! new ones, the decisions an insert makes once planned, and inserts on
//! many threads at once.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::engine::hnsw::graph::Graph;
use crate::engine::hnsw::log::{replanned, tops};
use crate::engine::hnsw::nodes::{Fields, Nodes, Words};
use crate::engine::hnsw::scored::Gauge;
use crate::engine::hnsw::scratch::Visited;
use crate::engine::hnsw::view::{Hop, Shared, Source};
use crate::sync::read;

/// A node of row `row` at `x`, of top layer `level`, for `Nodes::append`.
fn fields(row: u64, level: u8, x: &[f32]) -> Fields<'_> {
    Fields { entry: (row, row, 1), level, vector: Words::Floats(x), norm: 0.5, same: graph::NONE }
}

/// Verifies: [DESIGN] RULES.md D1567. Arrays with room for two nodes and
/// one upper block take a node of layer 0 and one of layer 1, then refuse
/// a third. This is MC/DC of `Nodes::room`. Its first condition, a node's
/// room, is shown by the pair of a node of layer 0 with one node in and with
/// two. Its second, the blocks' room, by the pair of a node of layer 1 and
/// of layer 2 with one node in.
#[test]
fn arrays_take_nodes_while_they_have_room() {
    let nodes = Nodes::new(2, (4, 2), 0, (2, 1));
    assert!(nodes.room(0) && nodes.room(1) && !nodes.room(2), "one block, two nodes");
    let first = nodes.take_blocks(0);
    assert_eq!(nodes.append(&fields(7, 0, &[1.0, 2.0]), first), Some(0));
    assert!(nodes.room(1) && !nodes.room(2), "a block left, and one node");
    let second = nodes.take_blocks(1);
    assert_eq!(nodes.append(&fields(8, 1, &[3.0, 4.0]), second), Some(1));
    assert!(!nodes.room(0), "no node left");
    assert_eq!(nodes.append(&fields(9, 0, &[5.0, 6.0]), None), None);
    let mut out = [0.0_f32; 2];
    assert!(nodes.floats(1, &mut out));
    assert_eq!((out, nodes.row(1), nodes.level(1), nodes.level(2), nodes.norm(1)), ([3.0, 4.0], 8, Some(1), None, 0.5));
}

/// Verifies: [DESIGN] RULES.md D2903, D1567. A node's full vector is read
/// in place, as appended, and a widened copy shares it rather than copying
/// it word by word. A node not appended has none, and its floats read as
/// zeros. Regression test (R-TEST-7). Vectors were words of atomics read
/// one at a time into a buffer, which no kernel could measure in place.
#[test]
fn a_nodes_vector_is_read_in_place_and_shared_by_a_copy() {
    let nodes = Nodes::new(3, (4, 2), 0, (2, 1));
    assert_eq!(nodes.append(&fields(7, 0, &[1.0, 2.0, 3.0]), None), Some(0));
    assert_eq!(nodes.vector(0), Some([1.0, 2.0, 3.0].as_slice()));
    assert_eq!(nodes.vector(1), None, "none before its append");
    let mut out = [9.0_f32; 3];
    assert!(nodes.floats(1, &mut out));
    assert_eq!(out, [0.0; 3]);
    let wider = nodes.copied((4, 2), 0);
    assert_eq!(wider.vector(0).map(<[f32]>::as_ptr), nodes.vector(0).map(<[f32]>::as_ptr), "shared, not copied");
    let mut extended = Vec::new();
    wider.extend_floats(0, &mut extended);
    assert_eq!(extended, [1.0, 2.0, 3.0]);
}

/// Verifies: [DESIGN] RULES.md D1567, D97. A list written in place holds
/// the layer's most at once, and keeps layer 0's incoming counts as the
/// lists give them. A push past the most is refused, and an upper list of
/// a node of layer 0 takes nothing.
#[test]
fn lists_written_in_place_keep_their_counts() {
    let nodes = Nodes::new(1, (2, 1), 0, (4, 4));
    for (row, level) in [(0, 1), (1, 0), (2, 0), (3, 0)] {
        let blocks = nodes.take_blocks(level);
        nodes.append(&fields(row, level, &[0.0]), blocks).unwrap();
    }
    nodes.set_links((0, 0), &[1, 2, 3], Some(1));
    assert_eq!(nodes.links(0, 0).collect::<Vec<_>>(), [1, 2], "the most of layer 0");
    assert_eq!(nodes.kept(0, 0), Some(1));
    assert!(!nodes.push_link((0, 0), 3), "full");
    nodes.set_links((0, 0), &[3], None);
    assert!(nodes.push_link((0, 0), 1) && nodes.kept(0, 0).is_none());
    assert_eq!((nodes.incoming(1), nodes.incoming(2), nodes.incoming(3)), (1, 0, 1));
    nodes.set_links((0, 1), &[2], None);
    assert_eq!(nodes.links(0, 1).collect::<Vec<_>>(), [2]);
    assert!(!nodes.push_link((1, 1), 0), "node 1 is not on layer 1");
    nodes.recount();
    assert_eq!((nodes.incoming(1), nodes.incoming(2), nodes.incoming(3)), (1, 0, 1), "layer 0 alone is counted");
}

/// Verifies: [DESIGN] RULES.md D1567. A graph that fills its arrays copies
/// every node and list into arrays of twice the room, and retires the old.
/// A read that held the old ones finds the new ones and the nodes appended
/// to them.
#[test]
fn a_graph_widened_copies_its_nodes_and_readers_move_on() {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &config(2), (euclidean(), None), &budget).unwrap();
    let flat = clustered(64, 2, 4, 3);
    for (i, v) in flat.as_chunks::<2>().0.iter().enumerate() {
        hnsw.insert(v, row(i)).unwrap();
    }
    let mut shared = Shared::new(&hnsw.inner.graph, Hop::default()).unwrap();
    let old = Arc::clone(read(&hnsw.inner.graph).unwrap().nodes());
    let (before, _) = old.capacity();
    hnsw.insert(&[9.0, 9.0], 64).unwrap();
    let graph = read(&hnsw.inner.graph).unwrap();
    assert!(old.is_retired() && graph.nodes().capacity().0 >= before.saturating_mul(2), "widened");
    assert_eq!((graph.len(), old.len()), (65, 64));
    for id in 0..64 {
        assert_eq!(
            (graph.row(id), graph.level(id), graph.norm(id).to_bits()),
            (old.row(id), old.level(id), old.norm(id).to_bits()),
            "node {id}"
        );
    }
    let unlinked = (0..64).filter(|id| graph.links(*id, 0).len() == 0).count();
    assert_eq!(unlinked, 0, "every node's list copied");
    drop(graph);
    let mut out = Vec::new();
    assert_eq!(shared.row(64).ok().flatten(), Some(64), "the read moved to the new arrays");
    assert!(shared.node(64, &mut out).is_ok() && out == [9.0, 9.0]);
    let mut visited = Visited::default();
    visited.begin(65);
    let mut seen = 0_usize;
    let metric = euclidean();
    let gauge = Gauge::full(&metric, metric.probe(&[9.0, 9.0]));
    assert!(shared.hop((64, 0), &mut visited, gauge, &mut |_, _, _| seen = seen.saturating_add(1)).is_ok());
    assert!(seen > 0, "its lists are read");
}

/// Verifies: [DESIGN] RULES.md D1567. An insert planned is planned again
/// if maintenance swapped in another graph, or if it found the graph empty
/// and another insert added a node since. This is MC/DC of `replanned`.
/// Its first condition is shown by the pair of epochs 0 and 1 from a node.
/// The second, an empty graph searched, by entries `NONE` and 0 with a node
/// in. The third, a node since, by a search of nothing with no node in and
/// with one.
#[test]
fn an_insert_is_planned_again_once_its_graph_moved_on() {
    let mut graph = Graph::new(1, (2, 4), None);
    assert!(!replanned(&graph, (0, graph::NONE)), "empty, and still empty");
    graph.push((1, 1, 1), 0, &[0.0]);
    assert!(replanned(&graph, (0, graph::NONE)), "a node added since");
    assert!(!replanned(&graph, (0, 0)), "searched from it");
    graph.epoch = 1;
    assert!(replanned(&graph, (0, 0)), "another epoch");
}

/// Verifies: [DESIGN] RULES.md D1567. A node is made the entry once its
/// lists are in only if it tops the graph of its epoch. This is MC/DC of
/// `tops`. Its first condition is shown by the pair of epochs 0 and 1 at
/// layer 2. The second by layers 2 and 1 in epoch 0.
#[test]
fn a_node_is_the_entry_only_if_it_tops_its_graph() {
    let mut graph = Graph::new(1, (2, 4), None);
    graph.push((1, 1, 1), 1, &[0.0]);
    assert_eq!(graph.top(), 1, "the first is the entry at once");
    assert!(tops(&graph, 0, 2));
    assert!(!tops(&graph, 0, 1), "no higher");
    graph.epoch = 1;
    assert!(!tops(&graph, 0, 2), "another epoch");
}

/// Verifies: [DESIGN] RULES.md D1567, D1565. Inserts on four threads at
/// once into an empty graph, its arrays widened many times under them,
/// hold every row once, break no invariant of the graph, count each node's
/// incoming edges as its lists give them, and find the nearest rows as
/// inserts on one thread do.
#[test]
fn inserts_on_many_threads_link_every_node_beside_each_other() {
    let dims = 8;
    let flat = clustered(4_000, dims, 16, 5);
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4_u8 {
            scope.spawn(|| insert_each(&hnsw, &flat, dims, &next));
        }
    });
    let (held, broken) = hnsw.held().unwrap();
    assert!(broken.is_empty(), "{broken:?}");
    let mut rows: Vec<u64> = held.iter().map(|(r, _)| *r).collect();
    rows.sort_unstable();
    assert_eq!(rows, (0..4_000).map(row).collect::<Vec<_>>());
    let graph = read(&hnsw.inner.graph).unwrap();
    let again = graph.clone();
    again.recount();
    assert!((0..4_000).all(|id| graph.incoming(id) == again.incoming(id)), "incoming counts");
    drop(graph);
    let r = mean_recall(&|q| hnsw.nearest(q, 10, Search::default()).unwrap(), &flat, dims, &|_| true);
    let (one, _budget) = built(&flat, dims, None);
    let alone = mean_recall(&|q| one.nearest(q, 10, Search::default()).unwrap(), &flat, dims, &|_| true);
    assert!(r >= alone - 0.02_f64 && r >= 0.9_f64, "recall {r} against {alone} on one thread");
}

/// Inserts the rows of `flat` that `next` hands out, one at a time, until
/// none is left.
fn insert_each(hnsw: &Hnsw, flat: &[f32], dims: usize, next: &AtomicUsize) {
    loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        let Some(v) = flat.get(i.saturating_mul(dims)..i.saturating_add(1).saturating_mul(dims)) else { break };
        hnsw.insert(v, row(i)).unwrap();
    }
}
