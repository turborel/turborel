//! Groups whose links are cut in part, in the deterministic simulator
//! (RULES.md D4182, D4183). Links are cut both ways at random, each pair by
//! an even chance, standing long or flapping, or one member other than the
//! primary is cut off alone. Each run is checked throughout and then for
//! convergence, and the views a group goes through are counted, so a
//! primary falling silent and the threshold of STARTVIEWCHANGEs are shown
//! to bring no storm of view changes.

use std::ops::Range;

use turborel_test_support::replication::sim::{Report, plans};

use crate::simulation::sweep;

/// The seeds of the plans cutting links at random, standing and flapping.
const SEEDS_OF_PARTING: Range<u64> = 10_000..10_100;
const SEEDS_OF_FLAPPING: Range<u64> = 11_000..11_100;
/// The seeds of the plan cutting one member off alone.
const SEEDS_OF_ISOLATION: Range<u64> = 12_000..12_100;

/// The most moments cuts stand, twenty view timeouts, and the most moments
/// flapping ones do, two.
const STANDING: u64 = 1000;
const FLAPPING: u64 = 100;

/// The most views, on average over a sweep's runs, a group cut at random
/// goes through for each cut, standing or flapping. Measured at RULES.md
/// D4182's change, which it bounds with room to spare.
const VIEWS_PER_CUT: u64 = 2;

/// The runs of `reports` that cut links, and the views and cuts of them
/// all, the views shown so the sweeps can be compared.
fn views_and_cuts(replicas: u32, reports: &[Report]) -> (usize, u64, u64) {
    let cut = reports.iter().filter(|r| r.parted > 0).count();
    let (views, cuts) = reports.iter().fold((0, 0), |(views, cuts), r| (views + r.view, cuts + r.parted));
    eprintln!("groups of {replicas}: {views} views over {cuts} cuts in {cut} runs");
    (cut, views, cuts)
}

/// Verifies: [DESIGN] RULES.md D4182, D4183 [VRR §8.1]. Groups of four and
/// of five whose links are cut both ways at random for up to twenty view
/// timeouts at a time, and nothing else wrong, stay safe and converge, and
/// every group commits. Their views change at most `VIEWS_PER_CUT` times a
/// cut on average, so a primary falling silent and a group of four's lower
/// threshold of STARTVIEWCHANGEs bring no storm of view changes.
#[test]
fn groups_cut_in_part_stay_safe_and_change_views_little() {
    for replicas in [4, 5] {
        let reports = sweep(&plans::parting(replicas, STANDING), SEEDS_OF_PARTING);
        let (cut, views, cuts) = views_and_cuts(replicas, &reports);
        assert!(cut > 80, "links hardly cut in groups of {replicas}: {cut}");
        assert!(reports.iter().all(|r| r.committed > 0), "every group of {replicas} commits");
        assert!(views <= VIEWS_PER_CUT * cuts, "groups of {replicas} went through {views} views over {cuts} cuts");
    }
}

/// Verifies: [DESIGN] RULES.md D4182, D4183 [VRR §8.1]. The same of links
/// that flap, each cut for up to two view timeouts.
#[test]
fn groups_whose_links_flap_stay_safe_and_change_views_little() {
    for replicas in [4, 5] {
        let reports = sweep(&plans::parting(replicas, FLAPPING), SEEDS_OF_FLAPPING);
        let (cut, views, cuts) = views_and_cuts(replicas, &reports);
        assert!(cut > 80, "links hardly flapped in groups of {replicas}: {cut}");
        assert!(reports.iter().all(|r| r.committed > 0), "every group of {replicas} commits");
        assert!(views <= VIEWS_PER_CUT * cuts, "groups of {replicas} went through {views} views over {cuts} cuts");
    }
}

/// Verifies: [DESIGN] RULES.md D4182, D1620 [VRR §8.1]. Groups of three,
/// four and five, one member at a time other than the primary cut off
/// alone for up to twenty view timeouts, and nothing else wrong, keep
/// their first view and commit. The primary a quorum answers never falls
/// silent, and the member cut off never finds a quorum willing.
#[test]
fn a_member_cut_off_alone_never_moves_the_group() {
    for replicas in [3, 4, 5] {
        let reports = sweep(&plans::isolating(replicas, STANDING), SEEDS_OF_ISOLATION);
        assert!(reports.iter().filter(|r| r.parted > 0).count() > 80, "members hardly cut off in groups of {replicas}");
        let changed: Vec<(u64, u64)> =
            SEEDS_OF_ISOLATION.zip(&reports).filter(|(_, r)| r.view != 0).map(|(seed, r)| (seed, r.view)).collect();
        assert!(changed.is_empty(), "the seeds and last views of the groups of {replicas} that changed views: {changed:?}");
        assert!(reports.iter().all(|r| r.committed > 0), "every group of {replicas} commits");
    }
}
