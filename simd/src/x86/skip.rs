//! \[DESIGN\] The skip of codes on AVX2 and AVX-512 (RULES.md D1359), the
//! place found the one `portable::skip::skip_codes` finds. Each step
//! judges 64 codes, of one vector on AVX-512 and two on AVX2. A code's
//! byte is held by a set as the truffle of Hyperscan (Wang et al., NSDI
//! 2019) finds it: a byte look-up of the set's two tables by the code's
//! low four bits, the one of the code's high bit zeroed, and of a third
//! table by its next four, the bit of its three above the low four, and
//! the two ANDed. The escapes are compared, and the codes they quote
//! found of their bits as simdjson finds the characters a run of
//! backslashes escapes (Langdale and Lemire, "Parsing Gigabytes of JSON
//! per Second", VLDB Journal 2019, §3.1.1): a run of escapes of odd
//! length quotes the code after it, of even length none, and whether the
//! last of a block quotes the first of the next is carried. The codes
//! past the last whole step are judged by the portable body, from the
//! carry. A function of a set is called only by an `Isa` of it, made
//! only where the processor has it (`x86::isa`).

use std::arch::x86_64::{
    __m256i, __m512i, _mm_loadu_si128, _mm256_and_si256, _mm256_broadcastsi128_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256,
    _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8, _mm256_shuffle_epi8, _mm256_srli_epi16, _mm256_xor_si256, _mm512_and_si512,
    _mm512_broadcast_i32x4, _mm512_cmpeq_epi8_mask, _mm512_loadu_si512, _mm512_or_si512, _mm512_set1_epi8, _mm512_shuffle_epi8,
    _mm512_srli_epi16, _mm512_test_epi8_mask, _mm512_xor_si512,
};

use turborel::kernels::portable::skip::{ByteSet, Stops, skip_codes};

/// The codes a step judges.
pub(crate) const BLOCK: usize = 64;

/// The codes of a vector of AVX2.
const HALF: usize = 32;

/// Each odd bit of a block's word.
const ODD: u64 = 0xAAAA_AAAA_AAAA_AAAA;

/// The bit of each value of four bits in its table's octet, of its
/// three low ones, in each lane of 16.
const BITS: [i8; 16] = [1, 2, 4, 8, 16, 32, 64, i8::MIN, 1, 2, 4, 8, 16, 32, 64, i8::MIN];

/// The `N` bytes of `bytes` from `at`, if it has them.
fn block<const N: usize>(bytes: &[u8], at: usize) -> Option<&[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// Of a block's escapes, and 1 if its first code is quoted, the codes
/// they quote, and 1 if the next block's first is, as simdjson finds
/// them. Each run of escapes not begun quoted, taken from the odd bits,
/// carries a bit past its end into the code after it, and the parity of
/// the places where the run begins and ends tells an odd run, which
/// quotes that code, from an even one, which does not.
#[inline]
fn quoted_of(escapes: u64, carry: u64) -> (u64, u64) {
    let runs = escapes & !carry;
    let ends = (runs.wrapping_shl(1) | ODD).wrapping_sub(runs) ^ ODD;
    (ends ^ (escapes | carry), (ends & escapes) >> 63_u32)
}

/// What a block's step gives: the place found and whether it is quoted,
/// or the carry into the next block.
enum Step {
    Found(usize, bool),
    On(u64),
}

/// The step of the block at `at`, of its escapes and the codes each set
/// of `stops` holds, its first quoted if `carry` is 1, of the codes
/// below `len`.
#[inline]
fn step(at: usize, len: usize, (escapes, coded, quoted): (u64, u64, u64), carry: u64) -> Step {
    let (quotes, next) = quoted_of(escapes, carry);
    let left = len.saturating_sub(at);
    let within = u32::try_from(left).ok().and_then(|left| 1_u64.checked_shl(left)).map_or(u64::MAX, |bit| bit.wrapping_sub(1));
    let stops = ((coded & !escapes & !quotes) | (quoted & quotes)) & within;
    if stops != 0 {
        let place = stops.trailing_zeros();
        return Step::Found(at.saturating_add(usize::try_from(place).unwrap_or(0)), quotes.checked_shr(place).is_some_and(|q| q & 1 != 0));
    }
    if left <= BLOCK {
        let end = u32::try_from(left).ok().and_then(|left| quotes.checked_shr(left)).map_or(next, |q| q & 1);
        return Step::Found(len, end != 0);
    }
    Step::On(next)
}

/// The skip of the codes from `at`, the first quoted if `carry` is 1, by
/// the portable body.
fn rest(codes: &[u8], (at, len): (usize, usize), stops: &Stops, carry: u64) -> (usize, bool) {
    let mut from = at;
    if carry != 0 {
        let Some(&first) = codes.get(at).filter(|_| at < len) else { return (at, true) };
        if stops.quoted.holds(first) {
            return (at, true);
        }
        from = at.saturating_add(1);
    }
    let (found, quoted) = skip_codes(codes.get(from..).unwrap_or_default(), len.saturating_sub(from), stops);
    (from.saturating_add(found), quoted)
}

/// `Kernels::skip_codes` on AVX2.
pub(super) fn skip_avx2(codes: &[u8], len: usize, stops: &Stops) -> (usize, bool) {
    // SAFETY: an `Isa` of AVX2 is made only where the processor has it
    // (`x86::isa`), and only such a one calls this.
    unsafe { avx2(codes, len, stops) }
}

/// `Kernels::skip_codes` on AVX-512.
pub(super) fn skip_avx512(codes: &[u8], len: usize, stops: &Stops) -> (usize, bool) {
    // SAFETY: as `skip_avx2`'s, of AVX-512.
    unsafe { avx512(codes, len, stops) }
}

/// A set's two tables, each in both lanes of a vector of 32.
#[target_feature(enable = "avx2")]
fn tables_avx2(set: &ByteSet) -> (__m256i, __m256i) {
    // SAFETY: each table is 16 bytes, and an unaligned load reads exactly them.
    let (low, high) = unsafe { (_mm_loadu_si128(set.low.as_ptr().cast()), _mm_loadu_si128(set.high.as_ptr().cast())) };
    (_mm256_broadcastsi128_si256(low), _mm256_broadcastsi128_si256(high))
}

/// The codes of `codes` the set of `(low, high)` holds, by their bits in
/// their tables' octets `bits`, a bit a code.
#[target_feature(enable = "avx2")]
fn held_avx2(codes: __m256i, (low, high): (__m256i, __m256i), bits: __m256i) -> u32 {
    let octets =
        _mm256_or_si256(_mm256_shuffle_epi8(low, codes), _mm256_shuffle_epi8(high, _mm256_xor_si256(codes, _mm256_set1_epi8(i8::MIN))));
    _mm256_movemask_epi8(_mm256_cmpeq_epi8(_mm256_and_si256(octets, bits), bits)).cast_unsigned()
}

/// The skip, 64 codes a step of two vectors.
#[target_feature(enable = "avx2")]
fn avx2(codes: &[u8], len: usize, stops: &Stops) -> (usize, bool) {
    let (coded, quoted) = (tables_avx2(&stops.coded), tables_avx2(&stops.quoted));
    let (escape, nibble) = (_mm256_set1_epi8(stops.escape.cast_signed()), _mm256_set1_epi8(0x0F));
    // SAFETY: `BITS` is 16 bytes, and an unaligned load reads exactly them.
    let table = _mm256_broadcastsi128_si256(unsafe { _mm_loadu_si128(BITS.as_ptr().cast()) });
    let half = |half: &[u8]| {
        // SAFETY: `half` is 32 bytes, and an unaligned load reads exactly them.
        let v = unsafe { _mm256_loadu_si256(half.as_ptr().cast()) };
        let bits = _mm256_shuffle_epi8(table, _mm256_and_si256(_mm256_srli_epi16::<4>(v), nibble));
        let escapes = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, escape)).cast_unsigned();
        (escapes, held_avx2(v, coded, bits), held_avx2(v, quoted, bits))
    };
    let (mut at, mut carry) = (0_usize, 0_u64);
    while let Some(whole) = block::<BLOCK>(codes, at).filter(|_| at < len) {
        let (first, second) = whole.split_at(HALF);
        let ((e0, c0, q0), (e1, c1, q1)) = (half(first), half(second));
        let word = |low: u32, high: u32| u64::from(low) | (u64::from(high) << 32_u32);
        match step(at, len, (word(e0, e1), word(c0, c1), word(q0, q1)), carry) {
            Step::Found(place, quoted) => return (place, quoted),
            Step::On(next) => carry = next,
        }
        at = at.saturating_add(BLOCK);
    }
    rest(codes, (at, len), stops, carry)
}

/// A set's two tables, each in the four lanes of a vector of 64.
#[target_feature(enable = "avx512f")]
fn tables_avx512(set: &ByteSet) -> (__m512i, __m512i) {
    // SAFETY: as in `tables_avx2`.
    let (low, high) = unsafe { (_mm_loadu_si128(set.low.as_ptr().cast()), _mm_loadu_si128(set.high.as_ptr().cast())) };
    (_mm512_broadcast_i32x4(low), _mm512_broadcast_i32x4(high))
}

/// As `held_avx2`, of 64 codes.
#[target_feature(enable = "avx512f,avx512bw")]
fn held_avx512(codes: __m512i, (low, high): (__m512i, __m512i), bits: __m512i) -> u64 {
    let octets =
        _mm512_or_si512(_mm512_shuffle_epi8(low, codes), _mm512_shuffle_epi8(high, _mm512_xor_si512(codes, _mm512_set1_epi8(i8::MIN))));
    _mm512_test_epi8_mask(octets, bits)
}

/// The skip, 64 codes a step of one vector.
#[target_feature(enable = "avx512f,avx512bw")]
fn avx512(codes: &[u8], len: usize, stops: &Stops) -> (usize, bool) {
    let (coded, quoted) = (tables_avx512(&stops.coded), tables_avx512(&stops.quoted));
    let (escape, nibble) = (_mm512_set1_epi8(stops.escape.cast_signed()), _mm512_set1_epi8(0x0F));
    // SAFETY: `BITS` is 16 bytes, and an unaligned load reads exactly them.
    let table = _mm512_broadcast_i32x4(unsafe { _mm_loadu_si128(BITS.as_ptr().cast()) });
    let (mut at, mut carry) = (0_usize, 0_u64);
    while let Some(whole) = block::<BLOCK>(codes, at).filter(|_| at < len) {
        // SAFETY: `whole` is 64 bytes, and an unaligned load reads exactly them.
        let v = unsafe { _mm512_loadu_si512(whole.as_ptr().cast()) };
        let bits = _mm512_shuffle_epi8(table, _mm512_and_si512(_mm512_srli_epi16::<4>(v), nibble));
        let marks = (_mm512_cmpeq_epi8_mask(v, escape), held_avx512(v, coded, bits), held_avx512(v, quoted, bits));
        match step(at, len, marks, carry) {
            Step::Found(place, quoted) => return (place, quoted),
            Step::On(next) => carry = next,
        }
        at = at.saturating_add(BLOCK);
    }
    rest(codes, (at, len), stops, carry)
}
