//! Unit tests of the vector kernels. Each instruction set this processor
//! has keeps the kernels' contract, and its results are those of the
//! portable loops bit for bit (RULES.md R-TEST-1, R-TEST-2).

use super::*;

/// Verifies: [DESIGN] RULES.md D354, D460. The kernels of every
/// instruction set this processor has keep the contract of `Kernels`, XXH3's
/// loops giving what the portable ones give of every stripe count, secret
/// and length.
#[test]
fn every_available_set_keeps_the_contract() {
    for level in Simd::levels() {
        let simd = Simd::with_level(level).unwrap();
        assert_eq!(simd.level(), level);
        turborel_test_support::kernels::contract(&simd);
    }
}

/// Verifies: [DESIGN] RULES.md D570. The kernels of every instruction set
/// this processor has give what the portable bodies give, bit for bit, of
/// random inputs of every length, alignment, width and operator, nulls and
/// selections. `KERNEL_SEEDS` seeds from `KERNEL_SEEDS_FROM` run where
/// the environment sets them (`differential::seeds`).
#[test]
fn every_available_set_gives_the_portable_results() {
    for level in Simd::levels() {
        let simd = Simd::with_level(level).unwrap();
        turborel_test_support::differential::differential(&simd, turborel_test_support::differential::seeds(400));
    }
}

/// Verifies: [DESIGN] RULES.md D460, D570. A `Simd` is made only of a
/// level the processor has, whose name it keeps.
#[test]
fn a_level_lacked_makes_no_kernels() {
    for level in [Level::Sse2, Level::Avx2, Level::Avx512, Level::Neon] {
        assert_eq!(Simd::with_level(level).map(|s| s.level()), level.available().then_some(level), "{level:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D460. The portable set is always there, the
/// widest available is chosen, and a set the processor lacks is refused.
#[test]
fn levels_are_detected() {
    let available = Simd::levels();
    assert_eq!(available[0], Level::Portable);
    assert_eq!(Simd::detect().level(), *available.last().unwrap());
    assert_eq!(Simd::detect().name(), SIMD);
    for level in [Level::Sse2, Level::Avx2, Level::Avx512, Level::Neon] {
        assert_eq!(Simd::with_level(level).is_some(), available.contains(&level), "{level:?}");
    }
    #[cfg(target_arch = "x86_64")]
    assert!(available.contains(&Level::Sse2));
    #[cfg(target_arch = "aarch64")]
    assert!(available.contains(&Level::Neon));
}

/// Verifies: [DESIGN] RULES.md D460. Each level's loops give the portable
/// loops' hash of a whole 1 MiB input, block by block.
#[test]
fn each_set_hashes_a_large_input_as_the_portable_loops() {
    use turborel::hash::xxhash::{self, xxh3_64, xxh3_128};
    let input: Vec<u8> = (0..(1_u32 << 20_u32) + 13).map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()[0]).collect();
    for level in Simd::levels() {
        let simd = Simd::with_level(level).unwrap();
        assert_eq!(xxhash::xxh3_64_on(&simd, &input, 0), xxh3_64(&input), "{level:?}");
        assert_eq!(xxhash::xxh3_128_on(&simd, &input, 0), xxh3_128(&input), "{level:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1119, D1383. The substring search of every
/// instruction set this processor has finds the first place a naive search
/// finds, of haystacks of every length from 0 to 300 of two letters, with a
/// needle of every length from 1 to 40 placed at every place, alone and
/// with a second copy at the last place, and with none. A needle placed
/// past the last whole step is found by the last step, loaded over places
/// the steps before searched, and one placed below that step's first place
/// is found once, as the first, not again nor after a later copy.
///
/// Decision: the needle is placed or not, before the last step, across its
/// first place or in it, and a second copy follows it or not.
#[test]
fn every_set_finds_the_first_place_of_a_needle_at_every_place() {
    use turborel::hash::xxhash::xxh3_64_with_seed;
    let letter = |seed: u64, n: usize| b'a'.saturating_add(u8::from(xxh3_64_with_seed(&n.to_le_bytes(), seed) & 1 == 1));
    for level in Simd::levels() {
        let simd = Simd::with_level(level).unwrap();
        for len in 0..=300_usize {
            let base: Vec<u8> = (0..len).map(|n| letter(1, n)).collect();
            for width in 1..=40_usize {
                let needle: Vec<u8> = (0..width).map(|n| letter(u64::try_from(width).unwrap().wrapping_add(2), n)).collect();
                found_at_every_place(simd, &base, &needle);
            }
        }
    }
}

/// Searches `base` for `needle` by `simd`, not placed, then placed at each
/// place alone and with a second copy at the last place, against a naive
/// search.
fn found_at_every_place(simd: Simd, base: &[u8], needle: &[u8]) {
    let naive = |haystack: &[u8]| haystack.windows(needle.len()).position(|w| w == needle);
    let (level, len, width) = (simd.level(), base.len(), needle.len());
    assert_eq!(simd.find_bytes(base, needle), naive(base), "{level:?} none placed, {len} {width}");
    let Some(end) = len.checked_sub(width) else { return };
    for at in 0..=end {
        let mut haystack = base.to_vec();
        haystack.get_mut(at..at.saturating_add(width)).unwrap().copy_from_slice(needle);
        assert_eq!(simd.find_bytes(&haystack, needle), naive(&haystack), "{level:?} at {at}, {len} {width}");
        haystack.get_mut(end..).unwrap().copy_from_slice(needle);
        assert_eq!(simd.find_bytes(&haystack, needle), naive(&haystack), "{level:?} at {at} and {end}, {len} {width}");
    }
}

/// The lengths digested beyond every length up to `ALL_UP_TO`, each with
/// one byte either side. They are an odd length past two blocks, and those
/// of the pages and blocks a file holds.
const CHECKSUMMED: [usize; 7] = [3079, 4096, 8192, 16_384, 32_768, 65_536, 1 << 20];
/// Every length from 0 to this is digested, past several blocks of the
/// default secret's stripes.
const ALL_UP_TO: usize = 2200;

/// Verifies: [DESIGN] RULES.md D460, D3840. XXH3-64 and XXH3-128 digested
/// on every level this processor has give the built-in hash functions'
/// digests bit for bit, so a file one checksums the other reads. That
/// holds of every length from 0 to past several blocks, of the lengths of
/// pages and blocks a byte either side, of each input whole and cut in two
/// as a block's length and payload are, and streamed in pieces of many
/// sizes, of inputs no two alike.
#[test]
fn every_set_digests_checksums_as_the_hash_functions() {
    use turborel::hash::HashFunction;
    use turborel::hash::xxhash::{self, Xxh3, Xxh3Hash, Xxh128Hash};
    let longest = CHECKSUMMED.iter().max().unwrap().saturating_add(1);
    let input: Vec<u8> = (0..longest).map(|n| xxhash::xxh3_64_with_seed(&n.to_le_bytes(), 7).to_le_bytes()[3]).collect();
    let lengths = (0..=ALL_UP_TO).chain(CHECKSUMMED.iter().flat_map(|&l| [l.saturating_sub(1), l, l.saturating_add(1)]));
    let levels: Vec<Simd> = Simd::levels().into_iter().map(|l| Simd::with_level(l).unwrap()).collect();
    for len in lengths {
        let data = &input[..len];
        let (want64, want128) = (Xxh3Hash.hash(data), Xxh128Hash.hash(data));
        for simd in &levels {
            let level = simd.level();
            assert_eq!(xxhash::digest64_on(simd, &[data]), want64, "{level:?} XXH3-64 of {len}");
            assert_eq!(xxhash::digest128_on(simd, &[data]), want128, "{level:?} XXH3-128 of {len}");
            let cut = len.min(4);
            assert_eq!(xxhash::digest64_on(simd, &[&data[..cut], &data[cut..]]), want64, "{level:?} XXH3-64 of {len} cut at {cut}");
            assert_eq!(xxhash::digest128_on(simd, &[&data[..cut], &data[cut..]]), want128, "{level:?} XXH3-128 of {len} cut at {cut}");
        }
    }
    let page = &input[..8192];
    for piece in [1, 63, 64, 65, 255, 256, 257, 1000, 4096] {
        for simd in &levels {
            let mut state = Xxh3::new();
            page.chunks(piece).for_each(|chunk| state.update_on(simd, chunk));
            let level = simd.level();
            assert_eq!(state.digest64_on(simd), xxhash::xxh3_64(page), "{level:?} pieces of {piece}");
            assert_eq!(state.digest128_on(simd), xxhash::xxh3_128(page), "{level:?} pieces of {piece}");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D3901, lines asked for by the kernels.
/// Every level asks for the lines of any address, held, null or of
/// nothing, without a fault, and what it holds is unchanged.
#[test]
fn every_level_asks_for_lines_of_any_address() {
    let held = vec![7_u64; 64];
    let ends = [std::ptr::null(), std::ptr::dangling()];
    let lines: Vec<*const u8> = held.iter().map(|word| std::ptr::from_ref(word).cast()).chain(ends).collect();
    for level in Simd::levels() {
        Simd::with_level(level).unwrap().prefetch(&lines);
    }
    assert!(held.iter().all(|&word| word == 7));
}
