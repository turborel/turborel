//! \[DESIGN\] What a test reads of a DiskANN graph, built for tests and
//! the feature `test-hooks` alone (RULES.md D1529). It gives each live
//! node's row and stored vector, and each invariant of the graph found
//! broken. A node holds at most the graph's degree bound R of edges
//! [§2.2, Algorithm 2], each to a node other than itself that is
//! allocated and not a free slot, and the medoid is such a node while any
//! is live.

use std::sync::atomic::Ordering;

use super::DiskAnn;
use super::node::Node;
use crate::engine::hnsw::Held;
use crate::error::Result;
use crate::sync::lock_builtin;

/// A node as the checks read it, its number, whether it is a free slot,
/// and its edges.
type Read = (u32, bool, Vec<u32>);

impl DiskAnn {
    /// Each live node's row and stored vector, and each invariant of the
    /// graph found broken.
    ///
    /// # Errors
    ///
    /// The buffer pool's, and SQLCODE -916 for a malformed record.
    pub fn held(&self) -> Result<Held> {
        let allocated = lock_builtin(&self.inner.alloc).next;
        let (mut held, mut nodes) = (Vec::new(), Vec::new());
        for id in 0..allocated {
            let mut node = Node::default();
            self.read_node(id, &mut node)?;
            match (node.live(), node.count) {
                (true, 1..) => held.push((node.row, node.vector.clone())),
                (true, 0) | (false, _) => {}
            }
            nodes.push((id, node.free(), node.neighbours));
        }
        let mut broken = bounded(&nodes, self.inner.shape.degree);
        if held.is_empty() {
            return Ok((held, broken));
        }
        let medoid = self.inner.medoid.load(Ordering::Acquire);
        if no_node(&nodes, medoid) {
            broken.push(format!("the medoid {medoid} is no node, of {} live", held.len()));
        }
        Ok((held, broken))
    }
}

/// Each edge of `nodes` past the degree bound `degree`, to the node
/// itself, or to a node not allocated or free.
fn bounded(nodes: &[Read], degree: usize) -> Vec<String> {
    let mut broken = Vec::new();
    for (id, _, edges) in nodes.iter().filter(|(_, free, _)| !*free) {
        if edges.len() > degree {
            broken.push(format!("node {id} holds {} edges, past the bound {degree}", edges.len()));
        }
        for &to in edges {
            if to == *id {
                broken.push(format!("node {id} has an edge to itself"));
            }
            if no_node(nodes, to) {
                broken.push(format!("node {id} has an edge to {to}, no node"));
            }
        }
    }
    broken
}

/// Whether `to` is no node of `nodes` to lead to, past those allocated, as
/// `NO_NODE` is, or a free slot.
fn no_node(nodes: &[Read], to: u32) -> bool {
    nodes.get(usize::try_from(to).unwrap_or(usize::MAX)).is_none_or(|(_, free, _)| *free)
}

#[cfg(test)]
mod tests {
    use super::bounded;

    /// Verifies: [DESIGN] RULES.md D1529. Nodes whose edges keep the bound
    /// and lead to other nodes break no invariant. An edge past the bound,
    /// one to the node itself, one past the nodes allocated and one to a
    /// free slot are each found, and a free slot's edges, its free list's
    /// link, are not edges.
    ///
    /// MC/DC of a node being no node to lead to, past those allocated or
    /// free. Node 9 is past them, node 2 is allocated and free, and node 1
    /// is allocated and not free.
    #[test]
    fn a_graph_s_broken_invariants_are_each_found() {
        let sound = vec![(0, false, vec![1]), (1, false, vec![0]), (2, true, vec![7, 7, 7])];
        assert_eq!(bounded(&sound, 2), Vec::<String>::new());
        let broken = vec![(0, false, vec![0, 1, 9]), (1, false, vec![2]), (2, true, vec![])];
        let found = bounded(&broken, 2);
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.iter().any(|f| f.contains("past the bound")) && found.iter().any(|f| f.contains("to itself")), "{found:?}");
        assert!(found.iter().any(|f| f.contains("to 9")) && found.iter().any(|f| f.contains("to 2")), "{found:?}");
    }
}
