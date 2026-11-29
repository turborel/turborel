//! Unit tests of the bytes a group is counted as holding in memory
//! (`group/summary.rs`), which bound the header cache (`columns/cache.rs`).

use super::*;
use crate::value::Binary;

/// Verifies: [DESIGN] RULES.md D1090. A group's bytes count its lengths
/// lane's chunks and its imprints' edges, so a group without them counts
/// fewer. A bound's value counts the bytes it holds besides itself, a
/// binary string's as a text's. Each fails if the count leaves that part
/// out (R-TEST-7).
#[test]
fn a_groups_bytes_count_its_lanes_edges_and_every_bound() {
    let (pool, file) = file();
    let pages = plain_pages(&pool, file, 1024);
    let group = written(&pages, (100, 1), 4000);
    assert!(group.lane(1).is_some() && group.imprinted(), "a lane and imprints to count");
    let mut laneless = group.clone();
    laneless.lanes = vec![None; TYPES.len()];
    assert!(laneless.bytes() < group.bytes(), "the lane's chunks count");
    let mut unimprinted = group.clone();
    unimprinted.edges = vec![Vec::new(); TYPES.len()];
    assert!(unimprinted.bytes() < group.bytes(), "the edges count");
    let bounded = |bound: Value| {
        let mut g = group.clone();
        if let Some(zone) = g.columns.iter_mut().flatten().flatten().next() {
            zone.bounds = Some((bound.clone(), bound));
        }
        g.bytes()
    };
    let long = Value::Binary(Binary::new(vec![7; 300]));
    assert!(bounded(long) >= bounded(Value::Null).saturating_add(600), "a binary bound's bytes count");
}
