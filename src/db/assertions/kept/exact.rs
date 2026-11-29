//! \[DESIGN\] The exact sign of `s × 10^ds − k × 10^dk × c`, the way a
//! change moves an AVG's value toward its bound (RULES.md D51), for
//! operands whose product passes 128 bits. The magnitudes are unsigned
//! integers of as many 64-bit limbs as they need, the least significant
//! first, so no sign is taken from an approximate number.

use std::cmp::Ordering;

/// The decimal radix.
const RADIX: u64 = 10;

/// The limbs of `n`.
fn limbs(n: u128) -> Vec<u64> {
    vec![u64::try_from(n & u128::from(u64::MAX)).unwrap_or(u64::MAX), u64::try_from(n >> u64::BITS).unwrap_or(u64::MAX)]
}

/// `a` × `b`, exactly.
fn product(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = vec![0_u64; a.len().saturating_add(b.len())];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0_u128;
        for (j, &y) in b.iter().enumerate() {
            let Some(slot) = out.get_mut(i.saturating_add(j)) else { continue };
            // (2^64 - 1)^2 + 2 (2^64 - 1) is 2^128 - 1, so this cannot wrap.
            let term = u128::from(x).wrapping_mul(u128::from(y)).wrapping_add(u128::from(*slot)).wrapping_add(carry);
            *slot = u64::try_from(term & u128::from(u64::MAX)).unwrap_or(u64::MAX);
            carry = term >> u64::BITS;
        }
        if let Some(slot) = out.get_mut(i.saturating_add(b.len())) {
            *slot = u64::try_from(carry).unwrap_or(u64::MAX);
        }
    }
    out
}

/// `n` × 10^`d`.
fn shifted(n: u128, d: u32) -> Vec<u64> {
    (0..d).fold(limbs(n), |acc, _| product(&acc, &[RADIX]))
}

/// The order of the magnitudes `a` and `b`.
fn compared(a: &[u64], b: &[u64]) -> Ordering {
    let top = |v: &[u64]| v.iter().rposition(|&l| l != 0).map_or(0, |p| p.saturating_add(1));
    let (la, lb) = (top(a), top(b));
    la.cmp(&lb).then_with(|| a.iter().take(la).rev().cmp(b.iter().take(lb).rev()))
}

/// The sign of `s × 10^ds − k × 10^dk × c`, exactly.
pub(super) fn difference_sign((s, ds): (i128, u32), (k, dk): (i128, u32), c: i128) -> Ordering {
    let left = s.signum();
    let right = k.signum().saturating_mul(c.signum());
    if left != right || left == 0 {
        return left.cmp(&right);
    }
    let magnitudes = compared(&shifted(s.unsigned_abs(), ds), &product(&shifted(k.unsigned_abs(), dk), &limbs(c.unsigned_abs())));
    if left > 0 { magnitudes } else { magnitudes.reverse() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D51. The sign is exact where the terms
    /// pass 128 bits and differ by one, and by sign alone where their signs
    /// differ.
    #[test]
    fn the_sign_is_exact_past_128_bits() {
        let big = i128::MAX;
        assert_eq!(difference_sign((big, 1), (big, 0), 10), Ordering::Equal);
        assert_eq!(difference_sign((big, 1), (big.saturating_sub(1), 0), 10), Ordering::Greater);
        assert_eq!(difference_sign((big.saturating_sub(1), 1), (big, 0), 10), Ordering::Less);
        assert_eq!(difference_sign((big.checked_neg().unwrap(), 1), (big, 0), -10), Ordering::Equal);
        assert_eq!(difference_sign((big.checked_neg().unwrap(), 1), (big.saturating_sub(1), 0), -10), Ordering::Less);
        assert_eq!(difference_sign((5, 0), (big, 0), -1), Ordering::Greater);
        assert_eq!(difference_sign((0, 0), (big, 0), 0), Ordering::Equal);
    }
}
