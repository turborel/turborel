//! A whole build's handling of vectors of one row that share a hash.

use std::collections::HashMap;
use std::sync::Arc;

use super::super::tests::{layout, plugins, pool, tuning};
use super::*;

/// Verifies: [DESIGN] A whole build probes past a hash that another vector
/// of the same row holds, as an insert does, and counts a repeat of the
/// later vector on its own node. No two test vectors share an XXH3 hash,
/// so the build's map is given one that does. This is a regression test.
/// Before the fix, the build refused the second vector with SQLCODE -900.
#[test]
fn a_build_probes_past_a_shared_hash() {
    let (pool, file, budget) = pool();
    let index = DiskAnn::create(pool, file, layout(4, 8), (tuning(), plugins(false)), Arc::clone(&budget)).unwrap();
    let (a, b) = ([1.0_f32, 2.0, 3.0, 4.0], [4.0_f32, 3.0, 2.0, 1.0]);
    let mut stored = Vec::new();
    index.inner.shape.vector_bytes(&a, &mut stored);
    let hash = hash_of(&stored);
    let mut loaded = Loaded {
        vectors: Some(b.to_vec()),
        rows: vec![7],
        counts: vec![1],
        keys: HashMap::from([((hash, 7), 0)]),
        sample: Vec::new(),
        seen: 0,
        reservation: budget.reserve(0, RESERVED_AS).unwrap(),
    };
    let mut random = Random::new(1);
    index.take(&mut loaded, &a, 7, (&mut random, usize::MAX)).unwrap();
    assert_eq!(loaded.keys.get(&(hash.wrapping_add(1), 7)), Some(&1));
    index.take(&mut loaded, &a, 7, (&mut random, usize::MAX)).unwrap();
    assert_eq!((loaded.rows.len(), loaded.counts.clone()), (2, vec![1, 2]));
}
