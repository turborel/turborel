//! Tests of covering radii (RULES.md D3930). A search within a radius by a
//! metric that meets the triangle inequality, or whose square roots do,
//! reads the lists their radii leave open and finds every row brute force
//! finds, after deletes and inserts, opened again and trained again. One
//! asking an accuracy finds that share.

use super::*;
use crate::engine::hnsw::Ball;
use crate::engine::ivf::covered::{may_hold, rounding};
use crate::index::vector::{Column, ball, distance, normed};
use crate::vector::Element;
use crate::vector::metric::{COSINE, EUCLIDEAN, EUCLIDEAN_SQUARED, MANHATTAN, built_in_metrics, metric_named};

/// The dimensions of the vectors searched.
const DIMS: usize = 16;

/// The engines' metric of the built-in metric `name`, as an index measures by it.
fn engine_metric(name: &str) -> Metric {
    let m = metric_named(&built_in_metrics(), name).unwrap();
    let column = Column { dims: u32::try_from(DIMS).unwrap(), element: Element::Float32 };
    Metric::new(m.name(), distance(&m, column)).with_norms(normed(&m)).with_ball(ball(&m))
}

/// The vectors of `flat`, `DIMS` each.
fn vectors(flat: &[f32]) -> impl Iterator<Item = &[f32]> {
    flat.as_chunks::<DIMS>().0.iter().map(<[f32; DIMS]>::as_slice)
}

/// A trained index by `metric` of `flat`, rows numbered from 0.
fn trained(flat: &[f32], metric: &Metric) -> (Ivf, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let ivf = Ivf::create(pool, file, &config(DIMS), (metric.clone(), None), &budget).unwrap();
    for (i, v) in vectors(flat).enumerate() {
        ivf.insert(v, row(i)).unwrap();
    }
    assert!(ivf.maintain().unwrap());
    (ivf, budget)
}

/// The rows of `live` within `radius` of `q` by `metric`, in order.
fn brute(live: &[(u64, &[f32])], metric: &Metric, q: &[f32], radius: f32) -> Vec<u64> {
    let mut rows: Vec<u64> = live.iter().filter(|(_, v)| metric.distance(q, v) <= radius).map(|(r, _)| *r).collect();
    rows.sort_unstable();
    rows
}

/// The rows `ivf` finds within `radius` of `q` as `reach` asks, in order.
fn found(ivf: &Ivf, q: &[f32], (radius, reach): (f32, Reach)) -> Vec<u64> {
    let mut rows: Vec<u64> = ivf.range(q, (radius, reach), Search::default()).unwrap().into_iter().map(|(_, r)| r).collect();
    rows.sort_unstable();
    rows
}

/// Radii about `q` midway between the distances of the `k`th and next
/// nearest of `live`, for each `k`, so no row lies on one.
fn radii(live: &[(u64, &[f32])], metric: &Metric, q: &[f32], ks: &[usize]) -> Vec<f32> {
    let mut d: Vec<f32> = live.iter().map(|(_, v)| metric.distance(q, v)).collect();
    d.sort_by(f32::total_cmp);
    ks.iter().filter_map(|k| Some(f32::midpoint(*d.get(k.checked_sub(1)?)?, *d.get(*k)?))).collect()
}

/// The queries, from the data's clusters and some far from them.
fn queries() -> Vec<Vec<f32>> {
    let near = clustered(12, DIMS, 10, 11);
    let far = clustered(4, DIMS, 10, 29).into_iter().map(|x| x * 3.0_f32);
    vectors(&near).map(<[f32]>::to_vec).chain(vectors(&far.collect::<Vec<f32>>()).map(<[f32]>::to_vec)).collect()
}

/// Verifies: [DESIGN] RULES.md D3930 (Uhlmann 1991). By EUCLIDEAN_SQUARED,
/// EUCLIDEAN, MANHATTAN and COSINE, a search within a radius asking no
/// share of the lists finds exactly the rows brute force finds, of radii
/// holding one row, ten and two hundred, and rules lists out to do so.
#[test]
fn a_range_by_a_metric_finds_every_row_within() {
    let flat = clustered(3_000, DIMS, 10, 9);
    let live: Vec<(u64, &[f32])> = vectors(&flat).enumerate().map(|(i, v)| (row(i), v)).collect();
    for name in [EUCLIDEAN_SQUARED, EUCLIDEAN, MANHATTAN, COSINE] {
        let metric = engine_metric(name);
        assert_ne!(metric.ball(), Ball::Unbounded, "{name} bounds");
        let (ivf, _budget) = trained(&flat, &metric);
        let lists = ivf.shape().unwrap().0;
        assert!(lists > 1);
        let (mut read, mut all) = (0_usize, 0_usize);
        for q in queries() {
            for radius in radii(&live, &metric, &q, &[1, 10, 200]) {
                assert_eq!(found(&ivf, &q, (radius, Reach::All)), brute(&live, &metric, &q, radius), "{name}, radius {radius}");
                let shape = ivf.snapshot().unwrap();
                let mut order = Vec::new();
                ivf.inner.order(&shape, &q, &mut order);
                read = read.saturating_add(ivf.inner.reached(&shape, &order, (radius, Reach::All), 1).len());
                all = all.saturating_add(lists);
            }
        }
        assert!(read < all, "{name} rules lists out, {read} of {all} read");
    }
}

/// Verifies: [DESIGN] RULES.md D3930. A search within a radius asking an
/// accuracy below 100 reads that share of the open lists, nearest first,
/// and finds at least that share of the rows within the radius; one
/// asking its own probes reads no more lists than that.
#[test]
fn a_range_asking_an_accuracy_finds_that_share() {
    let flat = clustered(3_000, DIMS, 10, 9);
    let live: Vec<(u64, &[f32])> = vectors(&flat).enumerate().map(|(i, v)| (row(i), v)).collect();
    let metric = engine_metric(EUCLIDEAN_SQUARED);
    let (ivf, _budget) = trained(&flat, &metric);
    for accuracy in [50_u8, 90] {
        let (mut share, mut asked) = (0.0_f64, 0_usize);
        for q in queries() {
            for radius in radii(&live, &metric, &q, &[200]) {
                let truth = brute(&live, &metric, &q, radius);
                let got = found(&ivf, &q, (radius, Reach::Share(accuracy)));
                assert!(got.iter().all(|r| truth.binary_search(r).is_ok()));
                share += float(got.len()) / float(truth.len());
                asked = asked.saturating_add(1);
            }
        }
        let mean = share / float(asked);
        assert!(mean * 100.0_f64 >= f64::from(accuracy), "accuracy {accuracy} found {mean}");
    }
    let q = &flat[..DIMS];
    let shape = ivf.snapshot().unwrap();
    let mut order = Vec::new();
    ivf.inner.order(&shape, q, &mut order);
    assert_eq!(ivf.inner.reached(&shape, &order, (f32::MAX, Reach::Lists(2)), 1).len(), 2);
    assert_eq!(ivf.inner.reached(&shape, &order, (f32::MAX, Reach::Share(0)), 1).len(), 1, "at least one");
}

/// Verifies: [DESIGN] RULES.md D3930. Covering radii stay bounds as
/// entries are deleted and inserted far from their centroids, the index is
/// opened again and measures them anew, and training writes the lists
/// anew: each search within a radius finds exactly what brute force finds
/// of the live rows.
#[test]
fn covering_radii_hold_after_deletes_and_inserts() {
    let flat = clustered(3_000, DIMS, 10, 9);
    let metric = engine_metric(EUCLIDEAN_SQUARED);
    let (ivf, budget) = trained(&flat, &metric);
    let gone = |r: u64| r % 10 < 3;
    for (i, v) in vectors(&flat).enumerate().filter(|(i, _)| gone(row(*i))) {
        ivf.remove(v, row(i)).unwrap();
    }
    // Each new row lies far out along the first dimension, past any row
    // of its list, so its list's radius must grow to find it.
    let far: Vec<f32> =
        vectors(&flat).step_by(97).flat_map(|v| v.iter().enumerate().map(|(d, x)| if d == 0 { x + 2.5_f32 } else { *x })).collect();
    let first = flat.len().checked_div(DIMS).unwrap();
    for (i, v) in vectors(&far).enumerate() {
        ivf.insert(v, row(first + i)).unwrap();
    }
    let mut live: Vec<(u64, &[f32])> = vectors(&flat).enumerate().filter(|(i, _)| !gone(row(*i))).map(|(i, v)| (row(i), v)).collect();
    live.extend(vectors(&far).enumerate().map(|(i, v)| (row(first + i), v)));
    let check = |index: &Ivf, what: &str| {
        for q in vectors(&far).step_by(3).map(<[f32]>::to_vec).chain(queries()) {
            for radius in radii(&live, &metric, &q, &[1, 10, 200]) {
                assert_eq!(found(index, &q, (radius, Reach::All)), brute(&live, &metric, &q, radius), "{what}, radius {radius}");
            }
        }
    };
    check(&ivf, "changed");
    let open =
        || Ivf::open(Arc::clone(&ivf.inner.pool), (ivf.inner.file, ivf.meta()), &config(DIMS), (metric.clone(), None), &budget).unwrap();
    check(&open(), "opened again");
    assert!(ivf.maintain().unwrap(), "past a fifth dead, it trains again");
    check(&ivf, "trained again");
    check(&open(), "trained and opened again");
}

/// Verifies: [DESIGN] RULES.md D3930. The bound rules a list out only
/// where its centre lies farther than its covering radius and the search's
/// radius together, on the distances or their roots, widened by their
/// rounding, and never by a metric that meets no triangle or a distance
/// not finite.
#[test]
fn the_bound_rules_out_only_past_the_triangle() {
    let none = 0.0_f64;
    assert!(may_hold(Ball::Distance, (10.0, 3.0, 7.0), none));
    assert!(!may_hold(Ball::Distance, (10.0, 3.0, 6.9), none));
    assert!(may_hold(Ball::Root, (100.0, 9.0, 49.0), none));
    assert!(!may_hold(Ball::Root, (100.0, 9.0, 48.0), none));
    assert!(!may_hold(Ball::Chord, (1.0, 0.09, 0.4), none));
    assert!(may_hold(Ball::Chord, (1.0, 0.09, 0.4), 0.05), "COSINE's rounding is in whole units");
    assert!(may_hold(Ball::Distance, (10.0, 3.0, 6.9), rounding(1 << 20)), "a distance widened by its rounding");
    assert!(may_hold(Ball::Unbounded, (1e30, 0.0, 0.0), none));
    assert!(may_hold(Ball::Distance, (f32::INFINITY, 0.0, 0.0), none));
    assert!(may_hold(Ball::Root, (10.0, f32::INFINITY, 0.0), none));
}
