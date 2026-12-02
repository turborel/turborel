//! Tests of what an IVF index trained, logged and taken by a copy that
//! follows a log (RULES.md D1580). A copy given the rows in another order
//! and the state its primary trained holds the same rows in each list, and
//! answers every search alike.

use super::*;
use crate::engine::ivf::logged::{state_bytes, state_of};

/// An index of the tests' configuration, empty, following a log if
/// `following`, coded by `quantizer` if given.
fn empty(dims: usize, quantizer: Option<Arc<dyn Quantizer>>, following: bool) -> Ivf {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let ivf = Ivf::create(pool, file, &config(dims), (euclidean(), quantizer), &budget).unwrap();
    ivf.follow(following);
    ivf
}

/// Inserts the vectors of `flat` numbered `rows`, each into both `a` and
/// `b`, `b` taking them last first.
fn both(flat: &[f32], dims: usize, rows: std::ops::Range<usize>, (a, b): (&Ivf, &Ivf)) {
    let vectors: Vec<&[f32]> = flat.chunks_exact(dims).collect();
    for i in rows.clone() {
        a.insert(vectors[i], row(i)).unwrap();
    }
    for i in rows.rev() {
        b.insert(vectors[i], row(i)).unwrap();
    }
}

/// Has the primary `a` train, logs what it trained, and gives it to `b`.
fn trained_into(a: &Ivf, b: &Ivf) {
    assert!(a.maintenance_due() && a.maintain().unwrap(), "the primary trains");
    let (generation, state) = a.trained().expect("what it trained, not yet logged");
    assert!(a.maintenance_due(), "due while unlogged");
    a.logged(generation);
    assert!(a.trained().is_none() && !a.maintenance_due(), "logged");
    b.train_as(&state).unwrap();
    assert!(b.trained().is_none(), "a copy following logs nothing");
}

/// The ten nearest to `q` through `ivf`, of the rows `keep` takes if given.
fn nearest(ivf: &Ivf, q: &[f32], keep: Option<u64>) -> Vec<(u32, u64)> {
    let mut filter = |r: u64| keep.is_none_or(|share| r.is_multiple_of(share));
    let search = Search { filter: Some(&mut filter), ..Search::default() };
    ivf.nearest(q, 10, search).unwrap().into_iter().map(|(d, r)| (d.to_bits(), r)).collect()
}

/// Verifies: [DESIGN] RULES.md D1580. A copy following a log, given rows
/// in the reverse of its primary's order, trains nothing of its own, its
/// maintenance due for nothing however many rows it holds. Given the
/// state its primary trained, then retrained at fourfold growth, it holds
/// the centroids bit for bit and the same rows in each list, coded or not,
/// and every search, filtered or not, gives the same rows at the same
/// distances.
#[test]
fn a_copy_given_the_trained_state_holds_the_same_lists() {
    let dims = 16;
    let flat = clustered(12_000, dims, 24, 61);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    for quantizer in [None, Some(sq8)] {
        let primary = empty(dims, quantizer.clone(), false);
        let copy = empty(dims, quantizer, true);
        both(&flat, dims, 0..2_500, (&primary, &copy));
        assert!(!copy.maintenance_due() && !copy.maintain().unwrap(), "a copy following trains nothing");
        assert_eq!(copy.shape().unwrap().0, 1);
        trained_into(&primary, &copy);
        assert_eq!(primary.listed().unwrap(), copy.listed().unwrap());
        both(&flat, dims, 2_500..12_000, (&primary, &copy));
        trained_into(&primary, &copy);
        let (state, lists) = primary.listed().unwrap();
        assert!(lists.len() > 16, "retrained: {}", lists.len());
        assert_eq!((state, lists), copy.listed().unwrap());
        for n in 0..20 {
            let q = flat.chunks_exact(dims).step_by(97).nth(n).unwrap();
            for keep in [None, Some(3), Some(50)] {
                assert_eq!(nearest(&primary, q, keep), nearest(&copy, q, keep), "query {n} keeping {keep:?}");
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1580, R10.10. A copy following a log past a
/// fifth of tombstones writes its lists again of the centroids it has,
/// which the log holds already, so it has nothing to log, and keeps the
/// rows its primary keeps in each list once the primary trains again.
/// Promoted, it trains of its own and has that to log.
#[test]
fn a_copy_compacts_its_lists_of_its_logged_centroids() {
    let dims = 8;
    let flat = clustered(3_000, dims, 12, 67);
    let (primary, copy) = (empty(dims, None, false), empty(dims, None, true));
    both(&flat, dims, 0..3_000, (&primary, &copy));
    trained_into(&primary, &copy);
    let before = copy.listed().unwrap().0;
    for i in 0..1_000 {
        primary.remove(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
        copy.remove(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
    }
    assert!(copy.maintenance_due() && copy.maintain().unwrap(), "compacted");
    assert_eq!(copy.counts().unwrap(), (2_000, 0));
    assert_eq!(copy.listed().unwrap().0, before, "the same centroids");
    assert!(copy.trained().is_none() && !copy.maintenance_due());
    trained_into(&primary, &copy);
    assert_eq!(primary.listed().unwrap(), copy.listed().unwrap());
    copy.follow(false);
    // Trained on 2,000, it trains again at 8,000.
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        copy.insert(v, row(i.checked_add(10_000).unwrap())).unwrap();
        copy.insert(v, row(i.checked_add(20_000).unwrap())).unwrap();
    }
    assert!(copy.maintenance_due() && copy.maintain().unwrap(), "promoted, it trains at fourfold growth");
    assert!(copy.trained().is_some(), "and has that to log");
}

/// Verifies: [DESIGN] RULES.md D1580 (MC/DC of `trained`, a state unlogged
/// and not following). Unlogged and not following, it gives the state;
/// logged (the first condition false), it gives none; following (the
/// second false), it gives none and is due for nothing.
#[test]
fn a_state_is_given_to_log_only_unlogged_and_not_following() {
    let dims = 8;
    let flat = clustered(1_000, dims, 8, 71);
    let ivf = empty(dims, None, false);
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        ivf.insert(v, row(i)).unwrap();
    }
    assert!(ivf.trained().is_none(), "untrained, nothing to log");
    assert!(ivf.maintain().unwrap());
    let (generation, state) = ivf.trained().unwrap();
    assert_eq!(state, state_bytes(&ivf.snapshot().unwrap()));
    ivf.follow(true);
    assert!(ivf.trained().is_none() && !ivf.maintenance_due(), "following");
    ivf.follow(false);
    assert!(ivf.trained().is_some() && ivf.maintenance_due());
    ivf.logged(generation);
    assert!(ivf.trained().is_none() && !ivf.maintenance_due(), "logged");
    ivf.logged(0);
    assert!(ivf.trained().is_none(), "an older generation logged changes nothing");
}

/// Verifies: [DESIGN] RULES.md D1580. A whole load of a copy following a
/// log trains nothing, enough rows though it is given, and is one list
/// holding every row; the primary's load of the same rows trains.
#[test]
fn a_copy_following_loads_untrained() {
    let dims = 8;
    let flat = clustered(2_000, dims, 8, 73);
    for (following, trained) in [(true, false), (false, true)] {
        let ivf = empty(dims, None, following);
        let mut entries = flat.chunks_exact(dims).enumerate().map(|(i, v)| Ok((v.to_vec(), row(i))));
        ivf.load(&mut entries, &Alone).unwrap();
        assert_eq!(ivf.shape().unwrap().0 > 1, trained, "following {following}");
        assert_eq!(ivf.counts().unwrap(), (2_000, 0));
    }
}

/// Asserts that `corrupt` refuses `bytes`, a state of `floats` centroid
/// floats, cut at any byte, with a byte after it, or of an unknown codec.
fn framing_refused(bytes: &[u8], floats: usize, corrupt: &dyn Fn(&[u8]) -> Option<Code>) {
    for cut in 0..bytes.len() {
        assert_eq!(corrupt(&bytes[..cut]), Some(Code::Corrupt), "cut at {cut}");
    }
    assert_eq!(corrupt(&[bytes, &[0]].concat()), Some(Code::Corrupt), "a byte after");
    let mut tag = bytes.to_vec();
    tag[floats.checked_mul(4).and_then(|n| n.checked_add(4)).unwrap()] = 2;
    assert_eq!(corrupt(&tag), Some(Code::Corrupt), "an unknown codec");
}

/// Asserts that `corrupt` refuses `bytes`, a state of `lists` lists, with
/// its first probe none or more than its lists, or its probes one short
/// of every accuracy.
fn probes_refused(bytes: &[u8], lists: u32, corrupt: &dyn Fn(&[u8]) -> Option<Code>) {
    let probes_at = bytes.len().checked_sub(400).unwrap();
    let (count_at, last_at) = (probes_at.checked_sub(4).unwrap(), bytes.len().checked_sub(4).unwrap());
    for (bad, why) in [(0_u32, "no probes"), (lists.checked_add(1).unwrap(), "more probes than lists")] {
        let mut wrong = bytes.to_vec();
        wrong[probes_at..].as_chunks_mut::<4>().0[0] = bad.to_le_bytes();
        assert_eq!(corrupt(&wrong), Some(Code::Corrupt), "{why}");
    }
    let mut short = bytes.to_vec();
    short[count_at..probes_at].copy_from_slice(&99_u32.to_le_bytes());
    short.truncate(last_at);
    assert_eq!(corrupt(&short), Some(Code::Corrupt), "a probe short of every accuracy");
}

/// Verifies: [DESIGN] RULES.md D1580, the state's format. It reads back as
/// written, coded or not, and its fingerprint is the XXH3 of it. Bytes
/// that are not a state are refused with SQLCODE -916: a state cut at any
/// byte or with a byte after it, floats no whole count of centroids, a
/// codec of no quantizer the index has or of an unknown tag, and probes of
/// none, of more than its lists, or short of one for every accuracy. A copy given
/// one is left as it was.
#[test]
fn a_trained_state_reads_back_and_malformed_ones_are_refused() {
    let dims = 8;
    let flat = clustered(1_000, dims, 8, 79);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let corrupt_of = |b: &[u8], q: Option<&Arc<dyn Quantizer>>| state_of(b, dims, q).err().map(|e| e.code);
    for quantizer in [None, Some(Arc::clone(&sq8))] {
        let ivf = empty(dims, quantizer.clone(), false);
        for (i, v) in flat.chunks_exact(dims).enumerate() {
            ivf.insert(v, row(i)).unwrap();
        }
        ivf.maintain().unwrap();
        let bytes = state_bytes(&ivf.snapshot().unwrap());
        let ((centroids, codec), probes) = state_of(&bytes, dims, quantizer.as_ref()).unwrap();
        assert_eq!(centroids, ivf.snapshot().unwrap().centroids);
        assert_eq!(codec.is_some(), quantizer.is_some());
        assert_eq!(probes, ivf.snapshot().unwrap().probes);
        assert_eq!(probes.len(), 100, "a count of probes for each accuracy");
        let lists = u32::try_from(centroids.len().checked_div(dims).unwrap()).unwrap();
        probes_refused(&bytes, lists, &|b| corrupt_of(b, quantizer.as_ref()));
        assert_eq!(ivf.fingerprint().unwrap(), crate::hash::xxhash::xxh3_64(&bytes));
        framing_refused(&bytes, centroids.len(), &|b| corrupt_of(b, quantizer.as_ref()));
        let before = ivf.listed().unwrap();
        assert_eq!(ivf.train_as(&bytes[..3]).err().map(|e| e.code), Some(Code::Corrupt));
        assert_eq!(ivf.listed().unwrap(), before, "left as it was");
    }
    let mut uneven = Vec::new();
    uneven.put_u32(3);
    uneven.extend_from_slice(&[0; 12]);
    uneven.push(0);
    assert_eq!(state_of(&uneven, dims, None).err().map(|e| e.code), Some(Code::Corrupt), "no whole centroid");
    let coded = {
        let ivf = empty(dims, Some(Arc::clone(&sq8)), false);
        for (i, v) in flat.chunks_exact(dims).enumerate() {
            ivf.insert(v, row(i)).unwrap();
        }
        ivf.maintain().unwrap();
        state_bytes(&ivf.snapshot().unwrap())
    };
    assert_eq!(state_of(&coded, dims, None).err().map(|e| e.code), Some(Code::Corrupt), "a codec of no quantizer");
}
