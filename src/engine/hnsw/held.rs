//! \[DESIGN\] What a test reads of an HNSW graph, built for tests and the
//! feature `test-hooks` alone (RULES.md D1529). It gives each live node's
//! row and vector, and each invariant of the graph found broken. A node's
//! list on a layer holds at most the layer's most [Malkov and Yashunin,
//! TPAMI 2020, Algorithm 1], each a node other than itself that is on the
//! layer, and the entry is a node of the top layer.

use super::Hnsw;
use super::graph::{Graph, NONE};
use crate::error::Result;
use crate::sync::read;

/// Each row and its vector, and each invariant found broken.
pub type Held = (Vec<(u64, Vec<f32>)>, Vec<String>);

impl Hnsw {
    /// `vector` as a node appended now keeps it, read back of its code
    /// under the graph's codebook if it keeps codes.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn kept_vector(&self, vector: &[f32]) -> Result<Vec<f32>> {
        let graph = read(&self.inner.graph)?;
        let Some(codec) = graph.codec() else { return Ok(vector.to_vec()) };
        let mut code = vec![0_u8; codec.code_bytes()];
        codec.encode(vector, &mut code);
        let mut kept = vec![0.0_f32; graph.dims];
        codec.decode(&code, &mut kept);
        Ok(kept)
    }

    /// Each live node's row and vector, and each invariant of the graph
    /// found broken.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn held(&self) -> Result<Held> {
        let graph = read(&self.inner.graph)?;
        let mut held = Vec::new();
        let (mut buf, mut code) = (vec![0.0_f32; graph.dims], Vec::new());
        for id in (0..u32::try_from(graph.len()).unwrap_or(NONE)).filter(|id| graph.is_live(*id)) {
            held.push((graph.row(id), graph.vector(id, (&mut code, &mut buf)).to_vec()));
        }
        Ok((held, broken(&graph)))
    }
}

/// Each invariant of `graph` found broken.
fn broken(graph: &Graph) -> Vec<String> {
    let mut broken = Vec::new();
    for id in 0..u32::try_from(graph.len()).unwrap_or(NONE) {
        linked(graph, id, &mut broken);
    }
    let (entry, top) = (graph.entry(), graph.top());
    if graph.len() > 0 {
        match graph.level(entry) {
            None => broken.push(format!("the entry {entry} is past the graph")),
            Some(level) => {
                if level != top {
                    broken.push(format!("the entry {entry} is on layer {level}, not the top {top}"));
                }
            }
        }
    }
    broken
}

/// Notes in `broken` each list of node `id` past its layer's most, and
/// each neighbour in one that is itself, past the graph or not on the
/// layer.
fn linked(graph: &Graph, id: u32, broken: &mut Vec<String>) {
    let top = graph.level(id).unwrap_or_default();
    for level in 0..=top {
        let links: Vec<u32> = graph.links(id, level).collect();
        if links.len() > graph.most(level) {
            broken.push(format!("node {id} holds {} neighbours on layer {level}, past {}", links.len(), graph.most(level)));
        }
        for to in links {
            if to == id {
                broken.push(format!("node {id} links to itself on layer {level}"));
            }
            match graph.level(to) {
                None => broken.push(format!("node {id} links on layer {level} to node {to}, past the graph")),
                Some(reaches) => {
                    if reaches < level {
                        broken.push(format!("node {id} links on layer {level} to node {to}, of layer {reaches}"));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph::Graph;
    use super::broken;

    /// Verifies: [DESIGN] RULES.md D1529. A graph of two nodes linked to
    /// each other on layer 0 breaks no invariant. A node linked to itself,
    /// to a node past the graph and to one below the layer, and an entry
    /// off the top layer, are each found.
    #[test]
    fn a_graph_s_broken_invariants_are_each_found() {
        let mut graph = Graph::new(1, (3, 6), None);
        let (a, b) = (graph.push((1, 1, 1), 1, &[1.0]), graph.push((2, 2, 1), 0, &[2.0]));
        graph.set_links(a, 0, &[b]);
        graph.set_links(b, 0, &[a]);
        graph.set_entry(a, 1);
        assert_eq!(broken(&graph), Vec::<String>::new());
        graph.set_links(a, 1, &[a, b, 9]);
        graph.set_entry(a, 2);
        let found = broken(&graph);
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.iter().any(|f| f.contains("to itself")) && found.iter().any(|f| f.contains("past the graph")), "{found:?}");
        assert!(found.iter().any(|f| f.contains("of layer 0")) && found.iter().any(|f| f.contains("not the top")), "{found:?}");
    }
}
