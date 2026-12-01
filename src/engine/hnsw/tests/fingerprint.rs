//! Tests of an HNSW graph's fingerprint (RULES.md D1584). It is the same
//! of a graph built twice alike and of its pages opened again, and differs
//! where the copies on a group's members would: rows inserted in another
//! order, and a row inserted and removed, as a transaction rolled back is
//! on the primary alone.

use super::*;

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
