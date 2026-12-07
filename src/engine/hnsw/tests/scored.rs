//! Searches measuring codes by the codec's measure of a query's codes
//! (RULES.md D2790) against searches decoding every code, as all did
//! before. The SQ8 measure is each metric of the decoded vector, and HNSW
//! and IVF searches re-ranked give the rows decoding gave, at no less
//! recall.

use std::sync::{Arc, OnceLock};

use super::*;
use crate::engine::hnsw::scored::{CodeScore, Gauge, Scorer};
use crate::engine::ivf::{self, Ivf};
use crate::index::vector::{Column, codec_quantizer, distance, normed};
use crate::vector::Element;
use crate::vector::kernels::squared_norm;
use crate::vector::metric::{COSINE, DOT, EUCLIDEAN, EUCLIDEAN_SQUARED, HAMMING, MANHATTAN, built_in_metrics, metric_named};
use crate::vector::quantizer::{BQ, PQ, built_in_quantizers, quantizer_named};

/// The dimensions of the vectors searched.
const DIMS: usize = 64;

/// The engines' metric of the built-in metric `name`, as an index of
/// `DIMS` dimensions measures by it.
fn engine_metric(name: &str) -> Metric {
    let m = metric_named(&built_in_metrics(), name).unwrap();
    let column = Column { dims: u32::try_from(DIMS).unwrap(), element: Element::Float32 };
    Metric::new(m.name(), distance(&m, column)).with_norms(normed(&m))
}

/// The quantizer `name`, the engines' own SQ8 or a database codebook's
/// measuring by EUCLIDEAN_SQUARED, as the tests' indexes do.
fn quantizer(name: &str) -> Arc<dyn Quantizer> {
    if name == SQ8 {
        return Arc::new(Sq8);
    }
    let metric = metric_named(&built_in_metrics(), EUCLIDEAN_SQUARED).unwrap();
    codec_quantizer(quantizer_named(&built_in_quantizers(), name).unwrap(), metric, 0)
}

/// A quantizer whose codecs have no measure of codes, so a search decodes
/// every code and measures the vector.
struct Decoding(Arc<dyn Quantizer>);

impl Quantizer for Decoding {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn train(&self, sample: &[f32], dims: usize, seed: u64) -> Result<Arc<dyn Codec>> {
        Ok(Arc::new(Plain(self.0.train(sample, dims, seed)?)))
    }
    fn read(&self, bytes: &[u8], dims: usize) -> Result<Arc<dyn Codec>> {
        Ok(Arc::new(Plain(self.0.read(bytes, dims)?)))
    }
}

/// A codec with no measure of codes.
struct Plain(Arc<dyn Codec>);

impl Codec for Plain {
    fn code_bytes(&self) -> usize {
        self.0.code_bytes()
    }
    fn encode(&self, vector: &[f32], out: &mut [u8]) {
        self.0.encode(vector, out);
    }
    fn decode(&self, code: &[u8], out: &mut [f32]) {
        self.0.decode(code, out);
    }
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
}

/// Verifies: [DESIGN] RULES.md D2790. The SQ8 codec's measure of codes
/// from a query is, within rounding, each metric of nearness in space of
/// the vector a code decodes to, in the metric's units, and it has none
/// of HAMMING, which a search measures on decoded vectors.
#[test]
fn sq8_codes_measure_as_their_decoded_vectors_d2790() {
    let flat = clustered(200, DIMS, 4, 3);
    let codec = Sq8.train(&flat, DIMS, 0).unwrap();
    let queries = clustered(5, DIMS, 4, 9);
    let (mut code, mut back) = (vec![0_u8; DIMS], vec![0.0_f32; DIMS]);
    for name in [EUCLIDEAN_SQUARED, EUCLIDEAN, MANHATTAN, DOT, COSINE] {
        let metric = engine_metric(name);
        for q in queries.as_chunks::<DIMS>().0 {
            let scorer: Scorer<'_> = codec.scorer(q, &metric).unwrap();
            assert!(scorer.units, "{name}");
            for v in flat.as_chunks::<DIMS>().0.iter().take(50) {
                codec.encode(v, &mut code);
                codec.decode(&code, &mut back);
                let norm = squared_norm(&back);
                let want = metric.between(metric.probe(q), (&back, norm));
                let got = scorer.score.distance(&code, norm);
                assert!((got - want).abs() <= 1e-4_f32 * want.abs().max(1.0_f32), "{name}: {got} against {want}");
            }
        }
    }
    assert!(codec.scorer(&queries[..DIMS], &engine_metric(HAMMING)).is_none());
}

/// A search of the nearest, by its query and its exact distances.
type Searching<'a> = dyn Fn(&[f32], Exact<'_>) -> Vec<(f32, u64)> + 'a;
/// An index's nearest search.
type Nearest<'a> = dyn Fn(&[f32], Search<'_>) -> Result<Vec<(f32, u64)>> + 'a;
/// An index's range search.
type Ranging<'a> = dyn Fn(&[f32], f32, Search<'_>) -> Result<Vec<(f32, u64)>> + 'a;

/// The ten nearest of each of 100 queries by `search`, re-scored exactly
/// against `flat`.
fn searched(flat: &[f32], search: &Searching<'_>) -> Vec<Vec<u64>> {
    let metric = euclidean();
    let queries = clustered(100, DIMS, 20, 7);
    queries
        .as_chunks::<DIMS>()
        .0
        .iter()
        .map(|q| {
            let mut exact = |r: u64| {
                let at = usize::try_from(r).unwrap().wrapping_mul(DIMS);
                Some(metric.distance(q, &flat[at..at.wrapping_add(DIMS)]))
            };
            search(q.as_slice(), &mut exact).into_iter().map(|(_, r)| r).collect()
        })
        .collect()
}

/// The share of the true ten nearest of the 100 queries in `found`.
fn recall_of(flat: &[f32], found: &[Vec<u64>]) -> f64 {
    let queries = clustered(100, DIMS, 20, 7);
    let hits: f64 = queries
        .as_chunks::<DIMS>()
        .0
        .iter()
        .zip(found)
        .map(|(q, rows)| {
            let pairs: Vec<(f32, u64)> = rows.iter().map(|r| (0.0_f32, *r)).collect();
            recall(&pairs, &brute(flat, DIMS, q, 10, &|_| true))
        })
        .sum();
    hits / 100.0
}

/// An HNSW index of `flat` keeping codes of `quantizer`, trained, and
/// its budget.
fn hnsw_of(flat: &[f32], quantizer: Arc<dyn Quantizer>) -> (Hnsw, Arc<MemoryBudget>) {
    let (hnsw, budget) = built(flat, DIMS, Some(quantizer));
    assert!(hnsw.maintain().unwrap() && hnsw.quantized().unwrap());
    (hnsw, budget)
}

/// An IVF index of `flat` keeping codes of `quantizer`, trained, and its
/// budget.
fn ivf_of(flat: &[f32], quantizer: Arc<dyn Quantizer>) -> (Ivf, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let config = ivf::Config { dims: DIMS, lists: 0, probes: 0, sample_per_list: 256, seed: 42, rerank: true };
    let ivf = Ivf::create(pool, file, &config, (euclidean(), Some(quantizer)), &budget).unwrap();
    for (i, v) in flat.as_chunks::<DIMS>().0.iter().enumerate() {
        ivf.insert(v, row(i)).unwrap();
    }
    assert!(ivf.maintain().unwrap() && ivf.shape().unwrap().1);
    (ivf, budget)
}

/// The indexes of one quantizer that the searches by codes and by
/// decoding are compared on, and their budgets, kept as long.
struct Indexes {
    name: &'static str,
    hnsw: Hnsw,
    hnsw_decoded: Hnsw,
    ivf: Ivf,
    ivf_decoded: Ivf,
    _budgets: [Arc<MemoryBudget>; 4],
}

/// The vectors indexed, and the indexes of each quantizer.
struct Built {
    flat: Vec<f32>,
    sets: Vec<Indexes>,
}

/// The vectors and indexes the nearest and range searches below share,
/// built once for both, as each would build the same twelve.
fn built_once() -> &'static Built {
    static BUILT: OnceLock<Built> = OnceLock::new();
    BUILT.get_or_init(|| {
        let flat = clustered(2_000, DIMS, 20, 17);
        let sets = [SQ8, PQ, BQ]
            .into_iter()
            .map(|name| {
                let scored = quantizer(name);
                let decoded: Arc<dyn Quantizer> = Arc::new(Decoding(quantizer(name)));
                let ((hnsw, a), (hnsw_decoded, b)) = (hnsw_of(&flat, Arc::clone(&scored)), hnsw_of(&flat, Arc::clone(&decoded)));
                let ((ivf, c), (ivf_decoded, d)) = (ivf_of(&flat, scored), ivf_of(&flat, decoded));
                Indexes { name, hnsw, hnsw_decoded, ivf, ivf_decoded, _budgets: [a, b, c, d] }
            })
            .collect();
        Built { flat, sets }
    })
}

/// Verifies: [DESIGN] RULES.md D2790, [EXTENSION] vector_standard R7.1.
/// HNSW and IVF searches re-ranked exactly, measuring codes by their
/// codec's measure of the query's codes, give for SQ8 and PQ the rows
/// that searches decoding every code give, and for each quantizer find at
/// least the share of the true ten nearest that decoding finds.
#[test]
fn searches_by_codes_give_the_rows_decoding_gave_d2790() {
    let Built { flat, sets } = built_once();
    for Indexes { name, hnsw, hnsw_decoded, ivf, ivf_decoded, .. } in sets {
        let (name, flat) = (*name, flat.as_slice());
        let by = |index: &Nearest<'_>| searched(flat, &|q, exact| index(q, Search { exact: Some(exact), ..Search::default() }).unwrap());
        let pairs = [
            ("hnsw", by(&|q, s| hnsw.nearest(q, 10, s)), by(&|q, s| hnsw_decoded.nearest(q, 10, s))),
            ("ivf", by(&|q, s| ivf.nearest(q, 10, s)), by(&|q, s| ivf_decoded.nearest(q, 10, s))),
        ];
        for (method, codes, decoding) in pairs {
            let (now, before) = (recall_of(flat, &codes), recall_of(flat, &decoding));
            assert!(now >= before, "{method} {name}: recall@10 {now} by codes, {before} decoding");
            if name != BQ {
                assert_eq!(codes, decoding, "{method} {name}");
            }
        }
    }
}

/// The rows of each of 20 queries within the distance of its tenth
/// nearest row, by `range` re-scored exactly against `flat`, sorted.
fn ranged(flat: &[f32], range: &Ranging<'_>) -> Vec<Vec<u64>> {
    let metric = euclidean();
    let queries = clustered(20, DIMS, 20, 11);
    let at = |r: u64| usize::try_from(r).unwrap().wrapping_mul(DIMS);
    queries
        .as_chunks::<DIMS>()
        .0
        .iter()
        .map(|q| {
            let tenth = *brute(flat, DIMS, q, 10, &|_| true).last().unwrap();
            let radius = metric.distance(q, &flat[at(tenth)..at(tenth).wrapping_add(DIMS)]);
            let mut exact = |r: u64| Some(metric.distance(q, &flat[at(r)..at(r).wrapping_add(DIMS)]));
            let mut rows: Vec<u64> = range(q.as_slice(), radius, Search { exact: Some(&mut exact), ..Search::default() })
                .unwrap()
                .into_iter()
                .map(|(_, r)| r)
                .collect();
            rows.sort_unstable();
            rows
        })
        .collect()
}

/// Verifies: [DESIGN] RULES.md D2790. A range search compares to its
/// radius only distances in the metric's units, so HNSW and IVF searches
/// of each quantizer within a radius give the rows that searches decoding
/// every code give, BQ's too, whose Hamming distances only rank.
#[test]
fn range_searches_by_codes_give_the_rows_decoding_gave_d2790() {
    let Built { flat, sets } = built_once();
    for Indexes { name, hnsw, hnsw_decoded, ivf, ivf_decoded, .. } in sets {
        let flat = flat.as_slice();
        assert_eq!(ranged(flat, &|q, r, s| hnsw.range(q, r, s)), ranged(flat, &|q, r, s| hnsw_decoded.range(q, r, s)), "hnsw {name}");
        assert_eq!(
            ranged(flat, &|q, r, s| ivf.range(q, (r, ivf::Reach::All), s)),
            ranged(flat, &|q, r, s| ivf_decoded.range(q, (r, ivf::Reach::All), s)),
            "ivf {name}"
        );
    }
}

/// A measure of codes giving each code its first byte.
struct First;

impl CodeScore for First {
    fn distance(&self, code: &[u8], _norm: f32) -> f32 {
        f32::from(code.first().copied().unwrap_or_default())
    }
}

/// Verifies: [DESIGN] RULES.md D2790. A measure of codes in the metric's
/// units serves nearest and range searches, and one that only ranks, as
/// BQ's Hamming does, serves nearest searches and no range search.
#[test]
fn a_measure_that_only_ranks_serves_no_radius_d2790() {
    let metric = euclidean();
    let q = [0.0_f32; 2];
    let probe = metric.probe(&q);
    for units in [true, false] {
        let scorer = Scorer { score: Box::new(First), units };
        assert!(Gauge::of(&metric, probe, (Some(&scorer), false)).codes.is_some(), "nearest, units {units}");
        assert_eq!(Gauge::of(&metric, probe, (Some(&scorer), true)).codes.is_some(), units, "range, units {units}");
    }
    assert!(Gauge::of(&metric, probe, (None, false)).codes.is_none());
}
