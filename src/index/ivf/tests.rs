//! Tests of the lists an IVF index's engine probes for a search it is
//! asked, apart from SQL.

use super::*;
use crate::engine::hnsw::tests::{clustered, euclidean, pages, row};
use crate::engine::ivf::Config;
use crate::index::{Approximation, FilterHint};
use crate::memory::MemoryBudget;

/// What a search of the ten nearest asks, or of the rows within `radius`,
/// with no count or accuracy of its own.
fn asked(radius: Option<f64>) -> Ask {
    Ask::of(&Approximation {
        first: 10,
        search_list: None,
        beam_width: None,
        probes: None,
        accuracy: None,
        widen: 1,
        radius,
        filter: FilterHint::None,
    })
}

/// Verifies: [DESIGN] RULES.md D3930. An index of no NPROBE probes, for a
/// query of the nearest rows, the least lists it measured to meet the
/// default TARGET_ACCURACY, and for a query within a radius one list in
/// eight. An NPROBE set is probed by either.
#[test]
fn an_index_of_no_nprobe_probes_the_measured_count_near_and_a_share_within() {
    let dims = 16;
    let flat = clustered(3_000, dims, 20, 17);
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let config = Config { dims, lists: 0, probes: 0, sample_per_list: 256, seed: 42, rerank: true };
    let ivf = Ivf::create(pool, file, &config, (euclidean(), None), &budget).unwrap();
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        ivf.insert(v, row(i)).unwrap();
    }
    assert!(ivf.maintain().unwrap());
    let lists = ivf.shape().unwrap().0;
    let measured = ivf.probes_for(DEFAULT_ACCURACY).unwrap();
    let engine = IvfEngine::of(ivf, 0, dims).unwrap();
    assert_eq!(engine.probed(&asked(None)).unwrap(), measured);
    assert_eq!(engine.probed(&asked(Some(0.3))).unwrap(), lists.div_ceil(AUTO_PROBE_SHARE));
    engine.probes.store(5, Ordering::Relaxed);
    assert_eq!(engine.probed(&asked(None)).unwrap(), 5);
    assert_eq!(engine.probed(&asked(Some(0.3))).unwrap(), 5);
}
