//! Tests of the probes an IVF index measures as it trains (RULES.md
//! D1580): the stop rule that keeps the least probes of each accuracy,
//! the queries' true neighbours never their own entries, the accuracy
//! the measured probes reach on queries it never saw, probes measured
//! again each time it trains anew, and probes that count the entries
//! deleted since.

use super::calibrate::{NEAREST, QUERIES, Z, table, thinned, training_sample};
use super::*;
use crate::sync::read;

/// Verifies: [DESIGN] RULES.md D1580, the stop rule. For each accuracy
/// the least probes kept are those whose queries' mean recall, less 1.96
/// standard errors, reaches it. Queries of one recall have no spread, so
/// their mean is kept as it is, a recall of exactly the accuracy enough.
/// Queries of the same mean but spread apart, as a query's neighbours
/// share lists, ask more probes. One query's recall stands alone; no
/// count is more than the lists or less than one; and no neighbours
/// measure nothing.
#[test]
fn the_least_probes_that_meet_each_accuracy_are_kept() {
    let alike = vec![(1..=10).collect::<Vec<usize>>(); 4];
    let even = table(&alike, 12);
    assert_eq!(even.len(), 100);
    let at = |table: &[u32], accuracy: usize| table[accuracy - 1];
    assert_eq!([at(&even, 1), at(&even, 10), at(&even, 11)], [1, 1, 2], "a tenth found by each probe");
    assert_eq!([at(&even, 90), at(&even, 91), at(&even, 100)], [9, 10, 10], "exactly 90% is enough");
    assert!(even.windows(2).all(|w| w[0] <= w[1]), "more accuracy never fewer probes");
    let half = [vec![1; 5], vec![10; 5]].concat();
    let spread = vec![vec![1; 10], vec![1; 10], half.clone(), half];
    let apart = table(&spread, 12);
    assert_eq!(at(&apart, 46), 1, "a mean of 0.75 less 1.96 × 0.144 is 0.467");
    assert_eq!([at(&apart, 47), at(&apart, 75)], [10, 10], "the spread asks every probe past it");
    assert_eq!(table(&[vec![1, 2]], 4)[50 - 1], 1, "one query's recall alone");
    assert_eq!(table(&[vec![1, 2]], 4)[51 - 1], 2);
    assert_eq!(table(&[vec![2]], 1), vec![1; 100], "no more than the lists");
    assert_eq!(table(&[vec![1]], 0), vec![1; 100], "no fewer than one");
    assert!(table(&[], 6).is_empty() && table(&[Vec::new()], 6).is_empty(), "no neighbours, nothing measured");
}

/// Verifies: [DESIGN] RULES.md D1580, the sample's size. `QUERIES` of
/// `NEAREST` neighbours each are the least that give the trials the
/// binomial bound asks to know a recall near 0.9 within 0.02 either way
/// at 95% confidence, of the quantile the stop rule keeps, were they
/// independent, and one query fewer gives too few.
#[test]
fn the_queries_are_the_least_the_binomial_bound_asks() {
    let trials = (1.96_f64 * 1.96_f64 * 0.9_f64 * 0.1_f64 / (0.02_f64 * 0.02_f64)).ceil();
    assert!((trials - 865.0_f64).abs() < 1e-9_f64);
    let given = |queries: usize| float(queries * NEAREST);
    assert!(given(QUERIES) >= trials, "{QUERIES} queries are enough");
    assert!(given(QUERIES - 1) < trials, "one fewer is not");
    assert!((Z * Z * 0.9_f64 * 0.1_f64 / (0.02_f64 * 0.02_f64)).ceil() <= given(QUERIES), "of the quantile kept");
}

/// Verifies: [DESIGN] RULES.md D1580, the queries and their neighbours.
/// A trained index takes `QUERIES` of its entries as queries, the same of
/// any order of its entries, and each query's neighbours are its
/// `NEAREST` true nearest among the other entries, by distance and then
/// row. Its own entry, nearest of all at distance 0, is never one, though
/// another row of the same vector is. An index of the same entries
/// inserted last first takes the same queries in the same order.
#[test]
fn a_query_never_counts_its_own_entry_and_finds_its_true_nearest() {
    let dims = 16;
    let mut flat = clustered(3_000, dims, 20, 3);
    let twin = flat[..dims].to_vec();
    flat.extend_from_slice(&twin);
    let (ivf, _budget) = built(&flat, dims, None);
    assert!(ivf.maintain().unwrap());
    let state = read(&ivf.inner.state).unwrap();
    let found = ivf.neighbours(&state, &Alone).unwrap();
    assert_eq!(found.len(), QUERIES);
    let metric = euclidean();
    for (query, best) in &found {
        assert!(best.iter().all(|f| f.1 != query.row), "row {} counted itself", query.row);
        let mut truth: Vec<(f32, u64)> = flat
            .chunks_exact(dims)
            .enumerate()
            .filter(|(i, _)| row(*i) != query.row)
            .map(|(i, v)| (metric.distance(&query.vector, v), row(i)))
            .collect();
        truth.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let rows: Vec<u64> = best.iter().map(|f| f.1).collect();
        let true_rows: Vec<u64> = truth.iter().take(NEAREST).map(|t| t.1).collect();
        assert_eq!(rows, true_rows, "row {}", query.row);
    }
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let other = Ivf::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    for (i, v) in flat.chunks_exact(dims).enumerate().rev() {
        other.insert(v, row(i)).unwrap();
    }
    assert!(other.maintain().unwrap());
    let other_state = read(&other.inner.state).unwrap();
    let rows = |f: &[(calibrate::Query, Vec<calibrate::Found>)]| f.iter().map(|(q, _)| (q.row, q.hash)).collect::<Vec<_>>();
    assert_eq!(rows(&other.neighbours(&other_state, &Alone).unwrap()), rows(&found), "the same queries, whatever order");
}

/// Verifies: [EXTENSION] vector_standard §9.2 R9.4, RULES.md D1580. The
/// least probes an index measured for an accuracy find at least that
/// share of the ten true nearest of queries it never saw, and fewer probes find less at 90%. Untrained it
/// measures none.
#[test]
fn the_probes_measured_meet_their_accuracy_on_other_queries() {
    let dims = 32;
    let flat = clustered(3_000, dims, 20, 3);
    let (ivf, _budget) = built(&flat, dims, None);
    assert_eq!(ivf.probes_for(90), None, "untrained, none measured");
    assert!(ivf.maintain().unwrap());
    for accuracy in [50_u8, 80, 90, 95] {
        let probes = ivf.probes_for(accuracy).unwrap();
        let reached = mean_recall(&probing(&ivf, Some(probes)), &flat, dims, &|_| true);
        assert!(reached >= f64::from(accuracy) / 100.0_f64, "{accuracy}%: {probes} probes reach {reached}");
    }
    let probes = ivf.probes_for(90).unwrap();
    if probes > 1 {
        let short = mean_recall(&probing(&ivf, Some(probes - 1)), &flat, dims, &|_| true);
        assert!(short < mean_recall(&probing(&ivf, Some(probes)), &flat, dims, &|_| true));
    }
}

/// Verifies: [DESIGN] RULES.md D1580, probes measured again on training.
/// An index whose state was given probes of every list, as a log might
/// hold, takes them; grown until it trains anew, it measures its probes
/// again of its new lists, and they are fewer.
#[test]
fn an_index_measures_its_probes_again_each_time_it_trains_anew() {
    let dims = 8;
    let flat = clustered(10_000, dims, 10, 29);
    let (ivf, _budget) = built(&flat[..dims * 700], dims, None);
    assert!(ivf.maintain().unwrap());
    let mut bytes = crate::engine::ivf::logged::state_bytes(&ivf.snapshot().unwrap());
    let every = u32::try_from(ivf.shape().unwrap().0).unwrap();
    let at = bytes.len() - 4 * 100;
    for p in bytes[at..].as_chunks_mut::<4>().0 {
        *p = every.to_le_bytes();
    }
    ivf.train_as(&bytes).unwrap();
    assert_eq!(ivf.probes_for(90), Some(ivf.shape().unwrap().0), "the state's probes taken");
    for (i, v) in flat.chunks_exact(dims).enumerate().skip(700) {
        ivf.insert(v, row(i)).unwrap();
    }
    assert!(ivf.maintain().unwrap());
    let (measured, held, lists) = {
        let state = read(&ivf.inner.state).unwrap();
        (ivf.calibrated(&state, &Alone).unwrap(), state.shape.probes.clone(), state.shape.heads.len())
    };
    assert_eq!(held, measured, "measured again");
    assert!(ivf.probes_for(90).is_some_and(|p| p < lists), "fewer than every list");
}

/// Verifies: [DESIGN] RULES.md D1580, the queries held out. The sample a
/// build or load trains its centroids on holds every entry but the
/// queries its probes are then measured by, so those stand for queries it
/// never saw.
#[test]
fn the_queries_are_held_out_of_the_training_sample() {
    let dims = 16;
    let flat = clustered(3_000, dims, 20, 3);
    let rows: Vec<u64> = (0..3_000).map(row).collect();
    let picked = training_sample(&flat, &rows, (dims, config(dims).seed));
    assert_eq!(picked.len(), (3_000 - QUERIES) * dims, "all but the queries");
    let (ivf, _budget) = built(&flat, dims, None);
    assert!(ivf.maintain().unwrap());
    let state = read(&ivf.inner.state).unwrap();
    let queries = ivf.neighbours(&state, &Alone).unwrap();
    let sampled: Vec<&[f32]> = picked.chunks_exact(dims).collect();
    for (query, _) in &queries {
        assert!(!sampled.contains(&query.vector.as_slice()), "row {} trained on", query.row);
    }
}

/// Verifies: [DESIGN] RULES.md D3930. The probes an accuracy asks count
/// the entries deleted since they were measured. With three in ten of the
/// rows deleted and the lists not yet written anew, the count for 90 is
/// the measured one times all entries over the live ones, rounded up, and
/// a search of it still finds nine in ten of the live nearest rows. Once
/// maintenance writes the lists anew it is the count measured again.
#[test]
fn the_probes_of_an_accuracy_count_the_deleted_entries() {
    let dims = 16;
    let flat = clustered(3_000, dims, 20, 17);
    let (ivf, _budget) = built(&flat, dims, None);
    assert!(ivf.maintain().unwrap());
    let fresh = ivf.probes_for(90).unwrap();
    let gone = |r: u64| r % 10 < 3;
    for (i, v) in flat.chunks_exact(dims).enumerate().filter(|(i, _)| gone(row(*i))) {
        ivf.remove(v, row(i)).unwrap();
    }
    assert_eq!(ivf.counts().unwrap(), (2_100, 900));
    let probes = ivf.probes_for(90).unwrap();
    assert_eq!(probes, (fresh * 3_000).div_ceil(2_100));
    let search = |q: &[f32]| ivf.nearest(q, 10, Search { probes: Some(probes), ..Search::default() }).unwrap();
    let found = mean_recall(&search, &flat, dims, &|r| !gone(r));
    assert!(found >= 0.9_f64, "recall {found} at {probes} probes");
    assert_eq!(thinned(4, (0, 9)), 4, "no live entry, as measured");
    assert!(ivf.maintain().unwrap());
    assert_eq!(ivf.counts().unwrap(), (2_100, 0));
    assert_eq!(ivf.probes_for(90), read(&ivf.inner.state).unwrap().shape.probes.get(89).map(|p| usize::try_from(*p).unwrap()));
}

/// Verifies: [DESIGN] RULES.md D3930. An index of no NPROBE probes, for a
/// search of the nearest rows asking no count, the least lists it
/// measured to meet the default TARGET_ACCURACY, fewer here than one in
/// eight, and for a search within a radius one list in eight, since what
/// it measured is the ten nearest and no range. A search's own count
/// comes first either way.
#[test]
fn no_nprobe_probes_the_measured_count_near_and_a_share_within() {
    let dims = 16;
    let flat = clustered(3_000, dims, 20, 17);
    let (ivf, _budget) = built(&flat, dims, None);
    assert!(ivf.maintain().unwrap());
    let lists = ivf.shape().unwrap().0;
    let share = lists.div_ceil(query::AUTO_PROBE_SHARE);
    let measured = ivf.probes_for(query::AUTO_ACCURACY).unwrap();
    assert!(measured < share, "{measured} measured, {share} the share");
    assert_eq!(ivf.inner.probes(None, lists, Wanted::Nearest(10)), measured);
    assert_eq!(ivf.inner.probes(None, lists, Wanted::Within(0.3)), share);
    assert_eq!(ivf.inner.probes(Some(5), lists, Wanted::Nearest(10)), 5);
    assert_eq!(ivf.inner.probes(Some(5), lists, Wanted::Within(0.3)), 5);
}
