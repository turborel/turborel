//! Tests of the lists an IVF index's engine probes for a search it is
//! asked, apart from SQL, and what those lists find against brute force.

use super::*;
use crate::engine::hnsw::tests::{clustered, euclidean, float, mean_recall, pages, row};
use crate::engine::ivf::Config;
use crate::index::{Approximation, FilterHint};
use crate::memory::MemoryBudget;

/// The default TARGET_ACCURACY an index aims at while its NPROBE is 0
/// (`vector/options.rs`, `DEFAULT_ACCURACY`).
const ACCURACY: u8 = 90;

/// The engine of an index of `flat`, `dims` each, trained, and its
/// budget.
fn trained(flat: &[f32], dims: usize) -> (IvfEngine, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let config = Config { dims, lists: 0, probes: 0, sample_per_list: 256, seed: 42, rerank: true };
    let ivf = Ivf::create(pool, file, &config, (euclidean(), None), &budget).unwrap();
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        ivf.insert(v, row(i)).unwrap();
    }
    assert!(ivf.maintain().unwrap());
    (IvfEngine::of(ivf, 0, dims).unwrap(), budget)
}

/// What a query of the ten nearest asks, or of the rows within `radius`,
/// of `accuracy` its own if any, of an index whose NPROBE is 0 and so
/// aims at its TARGET_ACCURACY (`options.rs`).
fn asked(radius: Option<f64>, accuracy: Option<u8>) -> Ask {
    Ask::of(&Approximation { accuracy, ..approximation_of(radius) }).of_index(Some(ACCURACY))
}

/// Verifies: [DESIGN] RULES.md D3930. A query of the nearest rows probes
/// the lists the index measured for its accuracy. A query within a
/// radius probes at least one list in eight, the measured count where it
/// asks more, as the index measures the ten nearest and no range. An
/// NPROBE set is probed by either.
#[test]
fn a_range_query_probes_at_least_the_share() {
    let dims = 16;
    let (engine, _budget) = trained(&clustered(3_000, dims, 10, 9), dims);
    let lists = engine.ivf.shape().unwrap().0;
    let share = lists.div_ceil(AUTO_PROBE_SHARE);
    let measured = engine.ivf.probes_for(ACCURACY).unwrap();
    assert!(measured < share, "{measured} measured, {share} the share");
    assert_eq!(engine.probed(&asked(None, None)).unwrap(), measured);
    assert_eq!(engine.probed(&asked(Some(0.3_f64), None)).unwrap(), share);
    let all = engine.ivf.probes_for(100).unwrap();
    assert_eq!(engine.probed(&asked(Some(0.3_f64), Some(100))).unwrap(), all.max(share), "the measured count where it is more");
    engine.probes.store(5, Ordering::Relaxed);
    // An NPROBE set leaves the index no accuracy to aim at (`options.rs`).
    let set = |radius| Ask::of(&approximation_of(radius)).of_index(None);
    assert_eq!(engine.probed(&set(None)).unwrap(), 5);
    assert_eq!(engine.probed(&set(Some(0.3_f64))).unwrap(), 5);
}

/// The approximation of a query of the ten nearest or of `radius`.
fn approximation_of(radius: Option<f64>) -> Approximation {
    Approximation {
        first: 10,
        search_list: None,
        beam_width: None,
        probes: None,
        accuracy: None,
        widen: 1,
        radius,
        filter: FilterHint::None,
    }
}

/// Verifies: [EXTENSION] (R9.1, R9.4) Through the index's engine, a query
/// of no count of its own finds nine in ten of the ten nearest rows by
/// brute force, and nine in ten of the rows within a radius that brute
/// force finds (RULES.md D3930).
#[test]
fn a_query_of_no_count_finds_nine_in_ten_near_and_within() {
    let dims = 16;
    // The queries of `mean_recall` are of twenty clusters.
    let spread = clustered(3_000, dims, 20, 17);
    let (engine, _budget) = trained(&spread, dims);
    let near = asked(None, None);
    let found = mean_recall(&|q| engine.search(q, &near, None).unwrap(), &spread, dims, &|_| true);
    assert!(found >= 0.9_f64, "recall@10 {found}");
    let flat = clustered(3_000, dims, 10, 9);
    let (ranged, _held) = trained(&flat, dims);
    let (metric, radius) = (euclidean(), 0.3_f32);
    let within = asked(Some(f64::from(radius)), None);
    let (mut got, mut truth) = (0_usize, 0_usize);
    for q in clustered(20, dims, 10, 11).chunks_exact(dims) {
        got = got.saturating_add(ranged.search(q, &within, None).unwrap().len());
        truth = truth.saturating_add(flat.chunks_exact(dims).filter(|v| metric.distance(q, v) <= radius).count());
    }
    assert!(truth > 0);
    assert!(float(got) >= 0.9_f64 * float(truth), "range found {got} of {truth}");
}
