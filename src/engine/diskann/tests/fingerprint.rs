//! Tests of a DiskANN graph's fingerprint (RULES.md D1584). It is the same
//! of a graph built twice alike and differs where the copies on a group's
//! members would: rows inserted in another order, and a row inserted and
//! removed, as a transaction rolled back is on the primary alone. It does
//! not follow the numbers its copy gave its nodes.

use super::*;
use crate::engine::diskann::node::Node;

/// An index of degree 16 of `points` at `rows`, inserted in that order.
fn of(points: &[Vec<f32>], rows: &[usize]) -> DiskAnn {
    let (pool, file, budget) = pool();
    let index = DiskAnn::create(pool, file, layout(8, 16), (tuning(), plugins(false)), budget).unwrap();
    for &i in rows {
        index.insert(&points[i], u64::try_from(i).unwrap()).unwrap();
    }
    index
}

/// Verifies: [DESIGN] RULES.md D1584. Two graphs of the same rows inserted
/// in the same order have one fingerprint, and a whole load made twice
/// has one too. The same rows inserted last first make another graph, so
/// copies replaying their rows in other orders differ. A row inserted and
/// removed leaves another graph than one never given it.
#[test]
fn a_fingerprint_is_the_graphs_whatever_its_numbering() {
    let (points, _) = dataset(400, 0, (8, 6), 103);
    let forward: Vec<usize> = (0..400).collect();
    let backward: Vec<usize> = (0..400).rev().collect();
    let one = of(&points, &forward);
    assert_eq!(one.fingerprint().unwrap(), of(&points, &forward).fingerprint().unwrap());
    assert_ne!(one.fingerprint().unwrap(), of(&points, &backward).fingerprint().unwrap(), "another order");
    let load = || loaded(&points, layout(8, 16), tuning(), false).fingerprint().unwrap();
    assert_eq!(load(), load(), "a load made twice");
    let rolled = of(&points, &forward[..200]);
    rolled.insert(&points[300], 300).unwrap();
    rolled.remove(&points[300], 300).unwrap();
    assert_ne!(rolled.fingerprint().unwrap(), of(&points, &forward[..200]).fingerprint().unwrap(), "a row rolled back");
}

/// A copy of `index` with its nodes numbered last first, each linked as
/// before, its medoid the same node.
fn renumbered(index: &DiskAnn) -> DiskAnn {
    let (pool, file, budget) = pool();
    let copy = DiskAnn::create(pool, file, layout(8, 16), (tuning(), plugins(false)), budget).unwrap();
    let len = lock_builtin(&index.inner.alloc).next;
    let new_id = |id: u32| len.checked_sub(1).and_then(|last| last.checked_sub(id)).unwrap();
    for _ in 0..len {
        copy.allocate().unwrap();
    }
    let mut node = Node::default();
    for old in 0..len {
        index.read_node(old, &mut node).unwrap();
        node.neighbours.iter_mut().for_each(|to| *to = new_id(*to));
        copy.put(new_id(old), &node).unwrap();
    }
    copy.inner.medoid.store(new_id(index.inner.medoid.load(Ordering::Acquire)), Ordering::Release);
    copy
}

/// Verifies: [DESIGN] RULES.md D1584. A copy whose nodes are numbered
/// last first, each linked as before, has the graph's fingerprint, and one
/// link changed makes another.
#[test]
fn a_graph_renumbered_keeps_its_fingerprint() {
    let (points, _) = dataset(300, 0, (8, 6), 109);
    let one = of(&points, &(0..300).collect::<Vec<_>>());
    let copy = renumbered(&one);
    assert_eq!(copy.fingerprint().unwrap(), one.fingerprint().unwrap(), "renumbered");
    copy.modify(0, |node| Ok(node.neighbours.pop().is_some())).unwrap();
    assert_ne!(copy.fingerprint().unwrap(), one.fingerprint().unwrap(), "a link changed");
}
