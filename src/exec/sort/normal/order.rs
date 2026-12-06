//! \[DESIGN\] (RULES.md D364, D3890) Rows put in the order of their
//! normal keys, stably. Each key is read past the bytes every key shares
//! first, which order nothing, so keys of strings of a long shared start
//! are sorted as short ones. Its first bytes past them, at most 16, are
//! taken as an integer beside its row's place, and the pairs sorted by
//! radix sort (`radix.rs`) if there are enough of them, else by comparison,
//! the place breaking ties. A key of more bytes is ordered by them alone
//! until two share them, and only a run of rows of equal first bytes is
//! sorted by the rest of their keys, compared as byte strings. That is the
//! key-prefix sort of AlphaSort (Nyberg et al., SIGMOD 1994), the poor
//! man's normalized key of Graefe (ACM Computing Surveys 2006): most
//! comparisons are of two integers held in the array sorted, and a key is
//! read where it lies only to break a tie. Rows of equal keys of strings
//! longer than their bytes hold are then sorted by the comparator `ties`,
//! stably, each run of them apart.

use std::cmp::Ordering;

use super::radix;

/// \[DESIGN\] The fewest keys a radix sort sorts, as below them its passes
/// over the counts cost more than comparisons.
const RADIX_LEAST: usize = 512;

/// The places, from 0, of `rows` rows whose keys `keys` holds, `width`
/// bytes each, in the keys' order, rows of equal keys in their places'
/// order, and if `truncates`, rows of equal keys ordered by `ties` of their
/// places. None if the rows are more than a place holds.
pub(in crate::exec::sort) fn order(
    (keys, rows): (&[u8], usize),
    width: usize,
    truncates: bool,
    ties: impl FnMut(u32, u32) -> Ordering,
) -> Option<Vec<u32>> {
    let count = u32::try_from(rows).ok()?;
    let skip = shared(keys, width);
    let rest = width.saturating_sub(skip);
    if rest == 0 {
        // Every key is alike, of no bytes too, so only `ties` orders them.
        let mut places: Vec<u32> = (0..count).collect();
        if truncates {
            tied(&mut places, |_, _| true, ties);
        }
        return Some(places);
    }
    let head = skip.saturating_add(size_of::<u128>()).min(width);
    // Past its first 16 bytes, a key's rest is compared only within a run
    // of rows of equal first bytes.
    let past = |a: u32, b: u32| key(keys, width, a).get(head..).cmp(&key(keys, width, b).get(head..));
    let long = head < width;
    let places = if rest <= size_of::<u64>() {
        settled(&by_radix(packed::<u64, { size_of::<u64>() }>(keys, (width, skip), u64::from_be_bytes)), (long, past), (truncates, ties))
    } else {
        settled(&by_radix(packed::<u128, { size_of::<u128>() }>(keys, (width, skip), u128::from_be_bytes)), (long, past), (truncates, ties))
    };
    Some(places)
}

/// The bytes every one of `keys`, `width` bytes each, has alike first.
fn shared(keys: &[u8], width: usize) -> usize {
    let mut each = keys.chunks_exact(width.max(1));
    let Some(first) = each.next() else { return 0 };
    let mut alike = width;
    for k in each {
        alike = first.iter().zip(k).take(alike).take_while(|(a, b)| a == b).count();
        if alike == 0 {
            break;
        }
    }
    alike
}

/// The key of the row at `place`.
fn key(keys: &[u8], width: usize, place: u32) -> &[u8] {
    let from = usize::try_from(place).unwrap_or(usize::MAX).saturating_mul(width);
    keys.get(from..from.saturating_add(width)).unwrap_or_default()
}

/// Each key of `keys`, `width` bytes, past its first `skip`, as an
/// unsigned integer of `N` bytes, its bytes first and zeros after, by
/// `of`, beside its place.
fn packed<K, const N: usize>(keys: &[u8], (width, skip): (usize, usize), of: impl Fn([u8; N]) -> K) -> Vec<(K, u32)>
where
    K: radix::Key,
{
    keys.chunks_exact(width)
        .zip(0_u32..)
        .map(|(k, place)| {
            let mut bytes = [0_u8; N];
            bytes.iter_mut().zip(k.get(skip..).unwrap_or_default()).for_each(|(to, from)| *to = *from);
            (of(bytes), place)
        })
        .collect()
}

/// `pairs`, in their keys' order, stably.
fn by_radix<K: radix::Key + Ord>(mut pairs: Vec<(K, u32)>) -> Vec<(K, u32)> {
    if pairs.len() >= RADIX_LEAST {
        return radix::sort(pairs);
    }
    // The place breaks ties, so the sort is stable.
    pairs.sort_unstable();
    pairs
}

/// The places of `pairs`, sorted by their first bytes, each run of equal
/// first bytes sorted by the rest of their keys by `past`, stably, if the
/// keys are `long`, past those bytes, and if `truncates`, each run of
/// equal keys by `ties`. A run of one row, which almost every row is of
/// keys that differ early, is read no further.
fn settled<K: Eq>(
    pairs: &[(K, u32)],
    (long, past): (bool, impl Fn(u32, u32) -> Ordering),
    (truncates, mut ties): (bool, impl FnMut(u32, u32) -> Ordering),
) -> Vec<u32> {
    let mut places: Vec<u32> = Vec::with_capacity(pairs.len());
    let mut from = 0_usize;
    while let Some(first) = pairs.get(from) {
        let run = pairs.get(from..).unwrap_or_default().iter().take_while(|p| p.0 == first.0).count().max(1);
        let start = places.len();
        places.extend(pairs.get(from..from.saturating_add(run)).unwrap_or_default().iter().map(|&(_, place)| place));
        if let Some(each) = places.get_mut(start..).filter(|each| each.len() > 1) {
            // Its places come in order, and a stable sort keeps them so.
            if long {
                each.sort_by(|&a, &b| past(a, b));
            }
            if truncates {
                tied(each, |a, b| past(a, b).is_eq(), &mut ties);
            }
        }
        from = from.saturating_add(run);
    }
    places
}

/// Each run of `places` whose keys are `equal` sorted by `ties`, stably.
fn tied(places: &mut [u32], equal: impl Fn(u32, u32) -> bool, mut ties: impl FnMut(u32, u32) -> Ordering) {
    let mut from = 0_usize;
    while from < places.len() {
        let first = places.get(from).copied().unwrap_or(0);
        let run = places.get(from..).unwrap_or_default().iter().take_while(|&&p| equal(first, p)).count().max(1);
        let to = from.saturating_add(run);
        if let Some(each) = places.get_mut(from..to) {
            each.sort_by(|&a, &b| ties(a, b));
        }
        from = to;
    }
}
