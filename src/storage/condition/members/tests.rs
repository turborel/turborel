//! Unit tests of the keys a runtime filter tells a scan (`members.rs`,
//! RULES.md D1294).

use super::*;
use crate::kernels::portable::bloom::{BLOCK_WORDS, bits_of, block_of};

/// XXH3's seed of the Bloom filters made here.
const SEED: u64 = 0x5EED;

/// A blocked Bloom filter of `blocks` blocks of the hashes of `keys`,
/// each the hash of the bits of the `f64` equal to it, as a join's table
/// hashes a whole number.
fn bloom(keys: &[i32], blocks: usize) -> Held {
    let hash = Words::new(SEED);
    let mut words = vec![0_u64; blocks.checked_mul(BLOCK_WORDS).unwrap()];
    for &k in keys {
        let h = hash.hash(f64::from(k).to_bits());
        let base = block_of(h, blocks).checked_mul(BLOCK_WORDS).unwrap();
        for (w, bit) in bits_of(h) {
            words[base.checked_add(w).unwrap()] |= bit;
        }
    }
    Held::Bloom { words, hash, seed: SEED }
}

/// Verifies: [DESIGN] RULES.md D1294. Each form holds every built key. A
/// bitmap holds, from its least on, the values whose bit is set, across
/// its words, and none below its least or past its words. A key set holds
/// its keys alone. A Bloom filter holds every built key, negative ones too,
/// by the hash a join gives a whole number, and few of the others. An
/// integer of another scale than the keys', or of 2^51 or more under a
/// Bloom filter, cannot be asked and is held.
#[test]
fn each_form_holds_its_keys() {
    let bits = Members::new(Held::Bits { least: 10, words: vec![0b101, 1 << 11_u32] }, 0, 16);
    let held: Vec<i64> = (0..200).filter(|&u| bits.may_hold(u, 0)).collect();
    assert_eq!(held, vec![10, 12, 85], "bits 0 and 2 of the first word, bit 11 of the second");
    assert!(!bits.may_hold(9, 0) && !bits.may_hold(i64::MIN, 0) && !bits.may_hold(i64::MAX, 0));
    assert!(bits.may_hold(11, 2), "another scale is not asked");
    let keys = Members::new(Held::Keys(vec![-7, 3, 9, 100]), 2, 16);
    let found: Vec<i64> = (-20..200).filter(|&u| keys.may_hold(u, 2)).collect();
    assert_eq!(found, vec![-7, 3, 9, 100]);
    assert!(keys.may_hold(4, 0), "another scale is not asked");
    let built: Vec<i32> = (-500_i32..500_i32).map(|k| k.checked_mul(37).unwrap()).collect();
    let filter = Members::new(bloom(&built, 16), 0, 16);
    assert!(built.iter().all(|&k| filter.may_hold(i64::from(k), 0)), "every built key");
    let others = (100_000..110_000_i64).filter(|&u| filter.may_hold(u, 0)).count();
    assert!(others < 1_000, "few of 10,000 keys not built: {others}");
    assert!(filter.may_hold(1_i64 << 51_u32, 0) && filter.may_hold(i64::MIN, 0), "too large to ask");
    assert!(filter.may_hold(100_001, 1), "another scale is not asked");
    let hundredths = Members::new(bloom(&built, 16), 2, 16);
    assert!((100_000..101_000_i64).all(|u| hundredths.may_hold(u, 2)), "keys not whole numbers are not asked of a Bloom filter");
}

/// Verifies: [DESIGN] RULES.md D1294 (MC/DC). A scan asks through its
/// first runs whatever they keep. After them it asks only if they kept
/// fewer than one in `share` of the rows asked, and not at exactly that
/// share. Runs past the first change nothing.
#[test]
fn a_scan_stops_asking_once_its_first_runs_kept_too_many() {
    let counted = |each: usize| {
        let members = Members::new(Held::Keys(vec![1]), 0, 3);
        for _ in 0_i32..2_i32 {
            members.count(80, each);
            assert!(members.asking(8), "through its first runs");
        }
        members.count(80, each);
        members
    };
    assert!(counted(9).asking(8), "27 of 240, under one in eight");
    assert!(!counted(10).asking(8), "30 of 240, one in eight");
    assert!(!counted(80).asking(8), "every row kept");
    let (few, many) = (counted(0), counted(80));
    few.count(80, 80);
    many.count(80, 0);
    assert!(few.asking(8) && !many.asking(8), "a run past the first is not counted");
}

/// Verifies: [DESIGN] RULES.md D3986. A Bloom filter asked of a vector at
/// once keeps the rows `may_hold` holds of each, of every row and of rows
/// given: every built key, the few others it holds, a key too large to
/// ask, and no null. Of another scale, or of keys held as a set, it is not
/// asked so, and the caller asks key by key.
#[test]
fn a_vector_asked_at_once_keeps_what_each_key_asked_keeps() {
    use crate::kernels::Portable;
    use crate::storage::{Ints, Mask};
    let built: Vec<i32> = (-300_i32..300_i32).map(|k| k.checked_mul(11).unwrap()).collect();
    let filter = Members::new(bloom(&built, 8), 0, 16);
    let mut units: Vec<i64> = (-4_000_i64..4_000_i64).collect();
    units.extend([1_i64 << 52_u32, -(1_i64 << 51_u32), i64::MIN, 22, 33]);
    let nulls = Mask::from_bools(&(0..units.len()).map(|n| n % 97 == 5 || n == units.len() - 1).collect::<Vec<_>>());
    let ints = Ints::new(units.clone(), 0, Some(nulls));
    let each = |rows: &mut dyn Iterator<Item = u32>| -> Vec<u32> {
        rows.filter(|&r| !ints.is_null(index(r)) && filter.may_hold(units[index(r)], 0)).collect()
    };
    let all = u32::try_from(units.len()).unwrap();
    let whole = filter.bloom_kept(&ints, None, &Portable).unwrap();
    assert_eq!(whole, each(&mut (0..all)));
    let place = |k: &i32| u32::try_from(i64::from(*k) + 4_000).unwrap();
    assert!(built.iter().all(|k| whole.contains(&place(k)) || ints.is_null(index(place(k)))), "every built key not null");
    assert!(whole.contains(&(all - 5)) && whole.contains(&(all - 4)) && whole.contains(&(all - 3)), "too large to ask: kept");
    assert!(!whole.contains(&(all - 1)), "a null is never kept");
    let given: Vec<u32> = (0..all).step_by(7).collect();
    assert_eq!(filter.bloom_kept(&ints, Some(&given), &Portable).unwrap(), each(&mut given.iter().copied()));
    assert!(filter.bloom_kept(&Ints::new(units.clone(), 2, None), None, &Portable).is_none(), "another scale");
    let keys = Members::new(Held::Keys(vec![1, 2]), 0, 16);
    assert!(keys.bloom_kept(&ints, None, &Portable).is_none(), "a key set is asked key by key");
}
