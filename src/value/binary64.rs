//! \[DESIGN\] The layout of an IEEE 754 binary64 number, an `f64`, which
//! code reads or builds from its bits: 52 fraction bits, then 11 bits of
//! exponent biased by 1023, then the sign. Defined once here, for numbers
//! of every kind, geometry's exact arithmetic, the keys of joins and the
//! XQuery numbers alike.

/// The bits of the fraction, below the exponent.
pub(crate) const FRACTION_BITS: u32 = 52;
/// The fraction's bits, in place.
pub(crate) const FRACTION_MASK: u64 = 0x000F_FFFF_FFFF_FFFF;
/// The biased exponent's 11 bits, once shifted down past the fraction.
pub(crate) const EXPONENT_MASK: u64 = 0x7FF;
/// The place of the sign bit, above the exponent.
pub(crate) const SIGN_SHIFT: u32 = 63;
/// The bias of the exponent: a biased exponent of 1023 is 2^0.
pub(crate) const EXPONENT_BIAS: i32 = 1023;
/// The least exponent of a normal number, 2^-1022.
pub(crate) const MIN_NORMAL_EXPONENT: i32 = -1022;
/// The greatest exponent of a finite number, 2^1023.
pub(crate) const MAX_NORMAL_EXPONENT: i32 = 1023;
/// The exponent of the unit of the least subnormal, 2^-1074: a number's
/// fraction, read as an integer, is so many units of it at the least
/// biased exponents.
pub(crate) const LEAST_EXPONENT: i32 = -1074;

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] the layout is binary64's, as Rust's `f64` has it:
    /// the fraction's width and mask, the bias of 1.0's exponent, the
    /// exponent of infinity all ones, the sign of -0.0, the range of
    /// normal exponents, and the least subnormal's unit below the least
    /// normal by the fraction's width.
    #[test]
    fn the_layout_is_binary64s() {
        assert_eq!(FRACTION_BITS, f64::MANTISSA_DIGITS - 1);
        assert_eq!(FRACTION_MASK, (1_u64 << FRACTION_BITS) - 1);
        assert_eq!(1.0_f64.to_bits() >> FRACTION_BITS, u64::from(EXPONENT_BIAS.unsigned_abs()));
        assert_eq!(f64::INFINITY.to_bits() >> FRACTION_BITS, EXPONENT_MASK);
        assert_eq!((-0.0_f64).to_bits() >> SIGN_SHIFT, 1);
        assert_eq!((MIN_NORMAL_EXPONENT, MAX_NORMAL_EXPONENT), (f64::MIN_EXP - 1_i32, f64::MAX_EXP - 1_i32));
        assert_eq!(LEAST_EXPONENT, MIN_NORMAL_EXPONENT - i32::try_from(FRACTION_BITS).unwrap());
    }
}
