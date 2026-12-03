//! A layer's search among nodes all as near as each other (RULES.md
//! D2841), as of an index of many equal vectors. The layer is a ring, each
//! node linked to the `LINKS` before it and the first ones to the last,
//! and the search starts at its last node, so the lowest ids are the
//! farthest walk away.

use super::*;
use crate::engine::hnsw::scratch::{Scored, Scratch, Visited};
use crate::engine::hnsw::search::search_layer;
use crate::engine::hnsw::view::{Each, Source, Step};

/// The links of each node of the ring.
const LINKS: u32 = 8;
/// The results a search keeps.
const EF: usize = 16;

/// A ring of `nodes` nodes, every one at distance 0 from any query, which
/// counts the nodes its searches reach.
struct Ring {
    nodes: u32,
    reached: usize,
}

impl Ring {
    /// The nodes node `id` links to.
    fn next(&self, id: u32) -> impl Iterator<Item = u32> + use<> {
        let nodes = self.nodes;
        (1..=LINKS).map(move |i| id.checked_add(nodes).and_then(|n| n.checked_sub(i)).and_then(|n| n.checked_rem(nodes)).unwrap_or(0))
    }
}

impl Source for Ring {
    fn dims(&self) -> usize {
        1
    }
    fn entry(&mut self) -> Step<(u32, u8)> {
        Ok((self.nodes.saturating_sub(1), 0))
    }
    fn hop(&mut self, (id, _): (u32, u8), visited: &mut Visited, _: Gauge<'_>, each: &mut Each<'_>) -> Step<()> {
        for e in self.next(id) {
            if visited.first(e) {
                self.reached = self.reached.saturating_add(1);
                each(e, Some(u64::from(e)), 0.0);
            }
        }
        Ok(())
    }
    fn measure(&mut self, _: u32, _: Gauge<'_>) -> Step<f32> {
        Ok(0.0)
    }
    fn node(&mut self, id: u32, out: &mut Vec<f32>) -> Step<Option<u64>> {
        out.clear();
        out.push(0.0);
        Ok(Some(u64::from(id)))
    }
    fn vectors(&mut self, ids: &[u32], out: &mut Vec<f32>) -> Step<()> {
        out.clear();
        out.resize(ids.len(), 0.0);
        Ok(())
    }
    fn links(&mut self, (id, _): (u32, u8), out: &mut Vec<u32>) -> Step<Option<usize>> {
        out.clear();
        out.extend(self.next(id));
        Ok(None)
    }
    fn row(&mut self, id: u32) -> Step<Option<u64>> {
        Ok(Some(u64::from(id)))
    }
    fn rows(&mut self, ids: &[u32], out: &mut Vec<u64>) -> Step<()> {
        out.clear();
        out.extend(ids.iter().map(|&id| u64::from(id)));
        Ok(())
    }
}

/// The nodes a search of layer 0 of a ring of `nodes` reaches, and the
/// results it keeps.
fn searched(nodes: u32) -> (usize, usize) {
    let mut ring = Ring { nodes, reached: 0 };
    let metric = euclidean();
    let q = [0.0_f32];
    let gauge = Gauge::of(&metric, metric.probe(&q), (None, false));
    let mut s = Scratch::default();
    s.visited.begin(0);
    let start = Scored { distance: 0.0, id: nodes.saturating_sub(1) };
    assert!(search_layer(&mut ring, gauge, (&[start], EF, 0), &mut s, &mut |_, _| true).is_ok());
    (ring.reached, s.results.len())
}

/// Verifies: [DESIGN] RULES.md D2841. A search of a layer whose every node
/// is as near the query as any other keeps `EF` of them and reaches as
/// many nodes on a ring of 20,000 as on one of 200, a few lists' worth, so
/// an insertion among many equal vectors reads no more of the graph than
/// among few. Regression test (R-TEST-7). The search ordered nodes of one
/// distance by their ids, and walked on until it held the lowest ids of
/// the whole layer, so a build of an index of equal vectors read every
/// node for each one.
#[test]
fn a_search_among_equal_distances_stops_once_it_holds_ef_d2841() {
    let (few, kept_few) = searched(200);
    let (many, kept_many) = searched(20_000);
    assert_eq!((kept_few, kept_many), (EF, EF));
    assert_eq!(few, many, "nodes reached on a ring of 200 and of 20,000");
    assert!(many <= EF.saturating_add(usize::try_from(LINKS).unwrap()), "{many} nodes reached");
}
