use super::super::spread::OPENED_MORSELS;
use super::{LIST_PART_COST, Round, costs, gains, read_in_all, shared};

/// A morsel taken back, EXECUTOR.SPREAD_MORSEL_COST's default.
const TRIPS: f64 = 700.0_f64;

/// The first round of `probes` lists of an index of `all` lists holding
/// `live` entries of `dims` dimensions.
fn round(probes: usize, (all, live): (usize, usize), dims: usize) -> Round {
    Round { lists: probes, entries: live.saturating_mul(probes).div_euclid(all), all, live, dims }
}

/// Verifies: [DESIGN] RULES.md D1580, D1518. The planner's choice on each
/// side of the crossover measured over three members of two threads each.
/// Reads of an index of 1,000 lists of 1,000 entries, unfiltered, probing
/// 6, 48 or 192 lists and asking 7 or 1,000 rows, measured slower spread
/// and share nothing, nor do reads of 223 lists of 224 entries of 256
/// dimensions. Reads filtered to a third probing 48 lists, filtered to a
/// fiftieth probing 6, and of an index of 64 lists of 15,625 entries
/// probing 16, measured faster spread and share all their work, with the
/// links of their default cost and costing nothing alike.
#[test]
fn a_read_in_rounds_spreads_only_past_the_measured_crossover() {
    let (many, few, long) = ((1_000, 1_000_000), (64, 1_000_000), (223, 50_000));
    for trips in [TRIPS, 0.0_f64] {
        for (probes, first) in [(6, 7), (48, 7), (192, 7), (192, 1_000)] {
            assert_eq!(shared(round(probes, many, 8), (None, first), trips), 0.0_f64, "{probes} probes, {first} rows");
        }
        for probes in [6, 48] {
            assert_eq!(shared(round(probes, long, 256), (None, 7), trips), 0.0_f64, "{probes} probes of 256 dimensions");
        }
        assert!(shared(round(48, many, 8), (Some(1.0_f64 / 3.0_f64), 7), trips) > 0.0_f64, "a third kept");
        assert!(shared(round(6, many, 8), (Some(0.02_f64), 7), trips) > 0.0_f64, "a fiftieth kept");
        assert!(shared(round(16, few, 8), (None, 7), trips) > 0.0_f64, "long lists");
    }
}

/// Verifies: [DESIGN] RULES.md D1580. A filter keeping a third has the
/// read scan three times its first round's lists and entries, in three
/// rounds, one keeping a fiftieth fifty times, in seven, up to the index's
/// lists and entries; each entry so filtered costs its fetch besides, and
/// more dimensions cost more.
#[test]
fn a_filter_widens_a_read_in_rounds_as_its_serial_search_widens() {
    let first = round(6, (1_000, 1_000_000), 8);
    let plain = read_in_all(first, None);
    assert_eq!((plain.1, plain.2), (6, 1));
    let third = read_in_all(first, Some(1.0_f64 / 3.0_f64));
    assert_eq!((third.1, third.2), (18, 3));
    assert!(third.0 > 3.0_f64 * plain.0, "each entry filtered costs a fetch besides");
    assert_eq!(read_in_all(first, Some(0.02_f64)).1, 300);
    assert_eq!(read_in_all(first, Some(0.02_f64)).2, 7);
    assert_eq!(read_in_all(first, Some(1e-9_f64)).1, 1_000, "no more than the index's lists");
    assert!(read_in_all(round(6, (1_000, 1_000_000), 256), None).0 > plain.0, "longer vectors");
}

/// Verifies: [DESIGN] RULES.md D1580 (MC/DC). A read gains spread only if
/// its work, halved, outweighs its lists' parts and twice its links. Work
/// just over twice its parts' starts with links costing nothing gains,
/// just under does not, so the parts decide; with links of their default
/// cost the same work does not, so the links decide.
#[test]
fn a_read_in_rounds_gains_spread_past_its_parts_and_links() {
    let parts = 10.0_f64 * LIST_PART_COST;
    assert!(gains(parts * 1.01_f64, (10, 1, 0), 0.0_f64), "just past its parts' starts");
    assert!(!gains(parts * 0.99_f64, (10, 1, 0), 0.0_f64), "just short of them");
    assert!(!gains(parts * 1.01_f64, (10, 1, 0), TRIPS), "its links of their default cost");
}

/// Verifies: [DESIGN] RULES.md D1580, D1518. A read in rounds spread
/// gives back the rows it asks of each list and a link's trips for each,
/// and opens as any part does.
#[test]
fn a_read_in_rounds_weighs_its_lists_work_against_its_links() {
    let (work, given, opened) = costs(50_000.0_f64, (7, 6), TRIPS);
    assert_eq!(work, 50_000.0_f64);
    assert_eq!(given, 42.0_f64 + 6.0_f64 * TRIPS);
    assert_eq!(opened, TRIPS * OPENED_MORSELS);
    assert_eq!(costs(1.0_f64, (0, 3), 0.0_f64).1, 1.0_f64, "at least one row given back");
}
