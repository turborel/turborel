//! \[DESIGN\] The substring search on AVX2 and AVX-512 (RULES.md D1119),
//! the place found the one `portable::find::find_bytes` finds. Each step
//! loads the 32 or 64 bytes from a place and as many from the needle's
//! length less one further on, compares the first with the needle's first
//! byte and the second with its last, and keeps a bit for each place where
//! both are equal. Each place so marked is compared with the whole needle,
//! in order, and the first that holds it is the answer. The places past
//! the last whole step are searched by one step more. It is loaded to end
//! where the last place the needle may start ends, and the places searched
//! before are left out of it (RULES.md D1383). A haystack shorter than a
//! step and the needle is searched by the portable body. A function of a
//! set is called only by an `Isa` of it, made only where the processor has
//! it (`x86::isa`).

use std::arch::x86_64::{
    __m256i, __m512i, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_set1_epi8,
    _mm512_cmpeq_epi8_mask, _mm512_loadu_si512, _mm512_set1_epi8,
};

use turborel::kernels::portable::find::{find_bytes, holds};

/// The `N` bytes of `bytes` from `at`, if it has them.
fn block<const N: usize>(bytes: &[u8], at: usize) -> Option<&[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// The first place from `at` on of `haystack` that holds `needle`, by the
/// portable body.
fn rest(haystack: &[u8], needle: &[u8], at: usize) -> Option<usize> {
    find_bytes(haystack.get(at..)?, needle).map(|found| at.saturating_add(found))
}

/// The first place of `marks`, places from `at`, that holds `needle`.
fn first_held(haystack: &[u8], needle: &[u8], at: usize, mut marks: u64) -> Option<usize> {
    while marks != 0 {
        let place = at.saturating_add(usize::try_from(marks.trailing_zeros()).unwrap_or(0));
        if holds(haystack, place, needle) {
            return Some(place);
        }
        marks &= marks.wrapping_sub(1);
    }
    None
}

/// `Kernels::find_bytes` on AVX2.
pub(super) fn find_avx2(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    // SAFETY: an `Isa` of AVX2 is made only where the processor has it
    // (`x86::isa`), and only such a one calls this.
    unsafe { avx2(haystack, needle) }
}

/// `Kernels::find_bytes` on AVX-512.
pub(super) fn find_avx512(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    // SAFETY: as `find_avx2`'s, of AVX-512.
    unsafe { avx512(haystack, needle) }
}

/// \[DESIGN\] Where the last step of `N` places is loaded, and the marks
/// of it to keep (RULES.md D1383). The haystack is `len` bytes, the needle
/// reaches `reach` past its first byte, and the steps stopped at `at`. The
/// step starts at the last place a step of the two loads may start, so its
/// places end where the last place the needle may start ends. Its marks
/// from `at` on are kept, as the steps before searched the places below.
/// None if the haystack is shorter than a step and the needle.
fn last_step<const N: usize>(len: usize, reach: usize, at: usize) -> Option<(usize, u64)> {
    let from = len.checked_sub(reach.checked_add(N)?)?;
    let searched = u32::try_from(at.checked_sub(from)?).ok()?;
    let below = 1_u64.checked_shl(searched).map_or(u64::MAX, |bit| bit.wrapping_sub(1));
    Some((from, !below))
}

/// The marks of the 32 places from `at`. A place is marked whose byte is
/// the needle's first, `first`, and whose byte `reach` further on is its
/// last, `last`.
#[target_feature(enable = "avx2")]
fn marks_avx2(haystack: &[u8], (at, reach): (usize, usize), (first, last): (__m256i, __m256i)) -> Option<u64> {
    let (ahead, behind) = (block::<32>(haystack, at)?, block::<32>(haystack, at.checked_add(reach)?)?);
    // SAFETY: `ahead` is the 32 bytes `block` checked lie in the haystack
    // from `at`, and an unaligned load reads exactly them.
    let ahead = unsafe { _mm256_loadu_si256(ahead.as_ptr().cast()) };
    // SAFETY: as of `ahead`, the 32 bytes checked from `at` + `reach`.
    let behind = unsafe { _mm256_loadu_si256(behind.as_ptr().cast()) };
    let both = _mm256_and_si256(_mm256_cmpeq_epi8(ahead, first), _mm256_cmpeq_epi8(behind, last));
    Some(u64::from(_mm256_movemask_epi8(both).cast_unsigned()))
}

/// The marks of the 64 places from `at`, as `marks_avx2`'s.
#[target_feature(enable = "avx512f,avx512bw")]
fn marks_avx512(haystack: &[u8], (at, reach): (usize, usize), (first, last): (__m512i, __m512i)) -> Option<u64> {
    let (ahead, behind) = (block::<64>(haystack, at)?, block::<64>(haystack, at.checked_add(reach)?)?);
    // SAFETY: `ahead` is the 64 bytes `block` checked lie in the haystack
    // from `at`, and an unaligned load reads exactly them.
    let ahead = unsafe { _mm512_loadu_si512(ahead.as_ptr().cast()) };
    // SAFETY: as of `ahead`, the 64 bytes checked from `at` + `reach`.
    let behind = unsafe { _mm512_loadu_si512(behind.as_ptr().cast()) };
    Some(_mm512_cmpeq_epi8_mask(ahead, first) & _mm512_cmpeq_epi8_mask(behind, last))
}

/// The search, 32 places a step.
#[target_feature(enable = "avx2")]
fn avx2(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else { return find_bytes(haystack, needle) };
    let bytes = (_mm256_set1_epi8(first.cast_signed()), _mm256_set1_epi8(last.cast_signed()));
    let reach = needle.len().saturating_sub(1);
    let mut at = 0_usize;
    while let Some(marks) = marks_avx2(haystack, (at, reach), bytes) {
        if let Some(place) = first_held(haystack, needle, at, marks) {
            return Some(place);
        }
        at = at.saturating_add(32);
    }
    match last_step::<32>(haystack.len(), reach, at) {
        Some((from, keep)) => first_held(haystack, needle, from, marks_avx2(haystack, (from, reach), bytes)? & keep),
        None => rest(haystack, needle, at),
    }
}

/// The search, 64 places a step.
#[target_feature(enable = "avx512f,avx512bw")]
fn avx512(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else { return find_bytes(haystack, needle) };
    let bytes = (_mm512_set1_epi8(first.cast_signed()), _mm512_set1_epi8(last.cast_signed()));
    let reach = needle.len().saturating_sub(1);
    let mut at = 0_usize;
    while let Some(marks) = marks_avx512(haystack, (at, reach), bytes) {
        if let Some(place) = first_held(haystack, needle, at, marks) {
            return Some(place);
        }
        at = at.saturating_add(64);
    }
    match last_step::<64>(haystack.len(), reach, at) {
        Some((from, keep)) => first_held(haystack, needle, from, marks_avx512(haystack, (from, reach), bytes)? & keep),
        None => rest(haystack, needle, at),
    }
}
