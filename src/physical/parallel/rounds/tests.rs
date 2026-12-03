use super::super::spread::OPENED_MORSELS;
use super::{Coded, READ_AGAIN, ROUND_COST, Round, cold_cost, costs, entry_cost, gains, read_in_all, shared};

/// A morsel taken back, EXECUTOR.SPREAD_MORSEL_COST's default.
const TRIPS: f64 = 700.0_f64;

/// The buffer pool's bytes, STORAGE.POOL_BYTES's default.
const POOL: usize = 128 << 20;

/// The first round of `probes` lists of an index of `all` lists holding
/// `live` entries of `dims` dimensions.
fn round(probes: usize, (all, live): (usize, usize), dims: usize) -> Round {
    Round { lists: probes, entries: live.saturating_mul(probes).div_euclid(all), all, live, dims, coded: Coded::Full }
}

/// Verifies: [DESIGN] RULES.md D1580, D1518. The planner's choice on each
/// side of the crossover measured over three members of two threads each,
/// the links of their default cost. Reads of an index of 1,000 lists of
/// 1,000 entries, unfiltered, probing 6, 48 or 192 lists and asking 7, 100
/// or 1,000 rows, or filtered to a third probing 6, measured slower spread
/// and share nothing, as do reads of 223 lists of 224 entries of 256
/// dimensions and one of 64 lists of 15,625 entries probing 6. Reads
/// filtered to a third probing 48 lists, filtered to a fiftieth probing 6
/// or 24, and of 64 lists probing 16 or filtered, measured faster spread
/// and share all their work.
#[test]
fn a_read_in_rounds_spreads_only_past_the_measured_crossover() {
    let (many, few, long) = ((1_000, 1_000_000), (64, 1_000_000), (223, 50_000));
    let third = Some(1.0_f64 / 3.0_f64);
    let fiftieth = Some(0.02_f64);
    for (probes, first) in [(6, 7), (48, 7), (192, 7), (48, 100), (192, 1_000)] {
        assert_eq!(shared((round(probes, many, 8), POOL), (None, first), TRIPS), 0.0_f64, "{probes} probes, {first} rows");
    }
    assert_eq!(shared((round(6, many, 8), POOL), (third, 7), TRIPS), 0.0_f64, "a third kept of 6 probes");
    assert_eq!(shared((round(6, few, 8), POOL), (None, 7), TRIPS), 0.0_f64, "6 long lists");
    for (probes, kept) in [(6, None), (48, None), (6, third)] {
        assert_eq!(shared((round(probes, long, 256), POOL), (kept, 7), TRIPS), 0.0_f64, "{probes} probes of 256 dimensions");
    }
    assert!(shared((round(48, many, 8), POOL), (third, 7), TRIPS) > 0.0_f64, "a third kept of 48 probes");
    assert!(shared((round(6, many, 8), POOL), (fiftieth, 7), TRIPS) > 0.0_f64, "a fiftieth kept");
    assert!(shared((round(24, many, 8), POOL), (fiftieth, 100), TRIPS) > 0.0_f64, "a fiftieth kept, 100 rows");
    assert!(shared((round(16, few, 8), POOL), (None, 7), TRIPS) > 0.0_f64, "16 long lists");
    assert!(shared((round(6, few, 8), POOL), (third, 7), TRIPS) > 0.0_f64, "long lists, a third kept");
}

/// Verifies: [DESIGN] RULES.md D1580. A filter keeping a third has the
/// read scan three times its first round's lists and entries, in three
/// rounds, one keeping a fiftieth fifty times, in seven, up to the index's
/// lists and entries; each entry so filtered costs its fetch besides, and
/// more dimensions cost more. The rounds of a filter read its entries
/// again in part, unless they read every list.
#[test]
fn a_filter_widens_a_read_in_rounds_as_its_serial_search_widens() {
    let first = round(6, (1_000, 1_000_000), 8);
    let plain = read_in_all((first, POOL), None);
    assert_eq!((plain.1, plain.2, plain.3), (6, 1, 1.0_f64));
    let third = read_in_all((first, POOL), Some(1.0_f64 / 3.0_f64));
    assert_eq!((third.1, third.2, third.3), (18, 3, READ_AGAIN));
    assert!(third.0 > 3.0_f64 * plain.0, "each entry filtered costs a fetch besides");
    let fiftieth = read_in_all((first, POOL), Some(0.02_f64));
    assert_eq!((fiftieth.1, fiftieth.2), (300, 7));
    let all = read_in_all((first, POOL), Some(1e-9_f64));
    assert_eq!((all.1, all.3), (1_000, 1.0_f64), "no more than the index's lists, each read once");
    assert!(read_in_all((round(6, (1_000, 1_000_000), 256), POOL), None).0 > plain.0, "longer vectors");
}

/// Verifies: [DESIGN] RULES.md D1580 (MC/DC). A read gains spread only if
/// its work, less what its rounds read again, halved, outweighs its
/// rounds' starts and its links. With links costing nothing, work just
/// over twice a round's start gains and just under does not, so the
/// round's start decides; read again it does not, so the reading again
/// decides; with links of their default cost it does not, so the links
/// decide.
#[test]
fn a_read_in_rounds_gains_spread_past_its_rounds_and_links() {
    let starts = 2.0_f64 * ROUND_COST;
    assert!(gains((starts * 1.01_f64, 1.0_f64), (10, 1, 0), 0.0_f64), "just past its round's start");
    assert!(!gains((starts * 0.99_f64, 1.0_f64), (10, 1, 0), 0.0_f64), "just short of it");
    assert!(!gains((starts * 1.01_f64, READ_AGAIN), (10, 1, 0), 0.0_f64), "read again");
    assert!(!gains((starts * 1.01_f64, 1.0_f64), (10, 1, 0), TRIPS), "its links of their default cost");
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

/// Verifies: [DESIGN] RULES.md D1580, D2790. An entry of a full vector
/// costs to measure what the sweep over dimensions measured of it, within
/// a tenth, in rows read of a whole scan's 55.4 ns, at 8, 32, 64, 128, 256
/// and 768 dimensions, and an entry of each quantizer's code what the
/// sweep measured of it at 64, 256 and 768, within a tenth.
#[test]
fn an_entry_costs_as_its_code_and_dimensions_measured() {
    let measured: [(usize, f64); 6] = [(8, 40.4), (32, 41.4), (64, 62.2), (128, 95.5), (256, 169.3), (768, 377.0)];
    for (dims, ns) in measured {
        let rows = ns / 55.4_f64;
        let priced = entry_cost(Coded::Full, dims);
        assert!((priced / rows - 1.0_f64).abs() < 0.1_f64, "{dims}: {priced} against {rows}");
    }
    let coded: [(Coded, [f64; 3]); 3] =
        [(Coded::Scalar, [28.2, 77.8, 230.4]), (Coded::Product, [31.3, 82.9, 272.8]), (Coded::Binary, [12.8, 15.0, 21.0])];
    for (coding, each) in coded {
        for (dims, ns) in [64, 256, 768].into_iter().zip(each) {
            let (rows, priced) = (ns / 55.4_f64, entry_cost(coding, dims));
            assert!((priced / rows - 1.0_f64).abs() < 0.1_f64, "{coding:?} of {dims}: {priced} against {rows}");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1580. An index whose vectors the buffer
/// pool holds reads each entry at what measuring it costs, and one whose
/// vectors are more than the pool at what the reads past the pool
/// measured, within a tenth. Tables of 80,000 rows of 768 dimensions and
/// 160,000 of 256 took 1,905 and 729 ns an entry, and 10,000 of 768 read
/// cold 1,962 ns.
#[test]
fn an_entry_past_the_buffer_pool_costs_its_bytes_read_cold() {
    let entry = |rows: usize, dims: usize| {
        let round = Round { lists: 50, entries: rows, all: 50, live: rows, dims, coded: Coded::Full };
        entry_cost(Coded::Full, dims) + cold_cost(round, POOL)
    };
    assert_eq!(entry(20_000, 768), entry_cost(Coded::Full, 768), "held by the pool");
    for (rows, dims, ns) in [(80_000, 768, 1_905.0_f64), (160_000, 256, 729.0_f64)] {
        let priced = entry(rows, dims);
        let read = ns / 55.4_f64;
        assert!((priced / read - 1.0_f64).abs() < 0.1_f64, "{rows} of {dims}: {priced} against {read}");
    }
    let cold = entry_cost(Coded::Full, 768)
        + cold_cost(Round { lists: 50, entries: 1, all: 50, live: 1 << 30, dims: 768, coded: Coded::Full }, POOL);
    assert!((cold / (1_962.0_f64 / 55.4_f64) - 1.0_f64).abs() < 0.1_f64, "read cold: {cold}");
}
