//! Exact numeric values [X3.135-1986 §4.2.2], integer significant digits
//! times 10^-scale, and their arithmetic [X3.135-1986 §5.9].

use std::cmp::Ordering;
use std::fmt;

use super::{ArithOp, MAX_EXACT_PRECISION};
use crate::error::{Code, Result, SqlState, fail_with};

mod quotient;

pub use quotient::{MIN_QUOTIENT_SCALE, quotient_bound};

/// An exact number, `units` × 10^-`scale`.
#[derive(Debug, Clone, Copy)]
pub struct Decimal {
    /// The significant digits, as an integer.
    pub units: i128,
    /// How many of them are after the decimal point.
    pub scale: u32,
}

/// [X3.135-1986 §4.2.2] Exact numbers are decimal, digits times a power of ten.
pub const RADIX: u32 = 10;
/// `RADIX` as the type of `Decimal::units`.
const RADIX_I128: i128 = 10;

/// 10^`n`, if it fits an `i128`.
pub fn pow10(n: u32) -> Option<i128> {
    RADIX_I128.checked_pow(n)
}

/// [X3.135-1986 §5.9 SR4b, SR4c] The precision and scale every value of
/// `op` of exact values within `(p1, s1)` and `(p2, s2)` is within, its
/// precision not capped. A sum or difference has a digit before the point
/// more than the wider operand has, at the larger scale. A product has
/// the digits of both, at the sum of the scales. None of a quotient, whose
/// scale is each value's own (`Decimal::checked_div`).
pub fn bound_of(op: ArithOp, (p1, s1): (u32, u32), (p2, s2): (u32, u32)) -> Option<(u32, u32)> {
    let (w1, w2) = (p1.saturating_sub(s1), p2.saturating_sub(s2));
    let (whole, scale) = match op {
        ArithOp::Add | ArithOp::Sub => (w1.max(w2).saturating_add(1), s1.max(s2)),
        ArithOp::Mul => (w1.saturating_add(w2), s1.saturating_add(s2)),
        ArithOp::Div => return None,
    };
    Some((whole.saturating_add(scale), scale))
}

fn too_big<T>() -> Result<T> {
    fail_with(
        Code::Data,
        SqlState::NUMERIC_VALUE_OUT_OF_RANGE,
        format!("[X3.135-1986 §5.9 GR6] the exact numeric result needs more than the implementor-defined {MAX_EXACT_PRECISION} digits"),
    )
}

impl Decimal {
    /// `units` × 10^-`scale`.
    pub fn new(units: i128, scale: u32) -> Decimal {
        Decimal { units, scale }
    }

    /// Number of significant decimal digits in the value.
    pub fn digits(&self) -> u32 {
        self.units.unsigned_abs().checked_ilog10().map_or(1, |l| l.saturating_add(1))
    }

    /// Whether it is a value of NUMERIC(`precision`, `scale`), its scale
    /// no larger and its digits no more.
    pub(super) fn fits(&self, precision: u32, scale: u32) -> bool {
        self.scale <= scale && self.digits_within(precision)
    }

    /// Whether its units have at most `precision` digits. A precision whose
    /// bound 128 bits cannot hold admits every value `units` holds.
    pub(super) fn digits_within(&self, precision: u32) -> bool {
        u128::from(RADIX).checked_pow(precision).is_none_or(|bound| self.units.unsigned_abs() < bound)
    }

    /// [X3.135-1986 §5.9 GR6a] a result "shall be exactly representable" in our precision.
    ///
    /// # Errors
    ///
    /// SQLCODE -301 if it needs more than `MAX_EXACT_PRECISION` digits.
    pub fn checked(self) -> Result<Decimal> {
        if self.fits(MAX_EXACT_PRECISION, MAX_EXACT_PRECISION) { Ok(self) } else { too_big() }
    }

    /// The units of this value written at a larger scale.
    fn at_scale(&self, scale: u32) -> Option<i128> {
        self.units.checked_mul(pow10(scale.checked_sub(self.scale)?)?)
    }

    /// [X3.135-1986 §5.9 SR4b] scale of a sum or difference is max(s1, s2).
    ///
    /// # Errors
    ///
    /// SQLCODE -301 if the sum needs more than `MAX_EXACT_PRECISION` digits.
    pub fn checked_add(self, o: Decimal) -> Result<Decimal> {
        let s = self.scale.max(o.scale);
        match (self.at_scale(s), o.at_scale(s)) {
            (Some(a), Some(b)) => a.checked_add(b).map_or_else(too_big, |sum| Decimal::new(sum, s).checked()),
            _ => too_big(),
        }
    }

    /// \[DESIGN\] The sum at the scale of `checked_add`, not judged
    /// against `MAX_EXACT_PRECISION` but held in the 128 bits of `units`.
    /// It is a set function's total so far, of which [ISO/IEC 9075:1992
    /// §6.5 GR2b iv] judges only the last (`checked`). None if 128 bits
    /// cannot hold it.
    pub fn wide_add(self, o: Decimal) -> Option<Decimal> {
        let s = self.scale.max(o.scale);
        Some(Decimal::new(self.at_scale(s)?.checked_add(o.at_scale(s)?)?, s))
    }

    /// The difference, with the scale of `checked_add`.
    ///
    /// # Errors
    ///
    /// As for `checked_add`.
    pub fn checked_sub(self, o: Decimal) -> Result<Decimal> {
        self.checked_add(o.negated())
    }

    /// [X3.135-1986 §5.9 SR4c] scale of a product is s1 + s2.
    ///
    /// # Errors
    ///
    /// SQLCODE -301 if the product needs more than `MAX_EXACT_PRECISION` digits.
    pub fn checked_mul(self, o: Decimal) -> Result<Decimal> {
        match (self.units.checked_mul(o.units), self.scale.checked_add(o.scale)) {
            (Some(u), Some(scale)) => Decimal::new(u, scale).checked(),
            _ => too_big(),
        }
    }

    /// Compare by algebraic value [X3.135-1986 §5.11 GR4].
    ///
    /// Values within `MAX_EXACT_PRECISION` digits and scale always rescale
    /// exactly. A value built outside those limits (the fields are public) is
    /// compared as `f64` rather than panicking.
    pub fn cmp_value(&self, o: &Decimal) -> Ordering {
        // Of one scale, as two values of a column are, the units compare.
        if self.scale == o.scale {
            return self.units.cmp(&o.units);
        }
        let s = self.scale.max(o.scale);
        match (self.at_scale(s), o.at_scale(s)) {
            (Some(a), Some(b)) => a.cmp(&b),
            _ => self.to_f64().total_cmp(&o.to_f64()),
        }
    }

    /// The nearest `f64`, rounded once, a tie to the even (RULES.md D1474).
    /// Two equal decimals have the same one and the conversion is monotonic.
    /// Units and a power of ten that are each an `f64` exactly give it by
    /// one division, which rounds once. Any other is read from its digits,
    /// as Rust's parsing rounds to nearest. NaN only if parsing failed,
    /// which it cannot. The units of the first are taken as an `i64`, one
    /// instruction to an `f64` where an `i128` takes a library call, and
    /// it is inlined, as every approximate operation on an exact number
    /// comes here. The others are apart.
    #[inline]
    pub fn to_f64(&self) -> f64 {
        if let Some(power) = usize::try_from(self.scale).ok().and_then(|s| EXACT_POWERS.get(s))
            && let Ok(units) = i64::try_from(self.units)
            && units.unsigned_abs() <= EXACT_UNITS
        {
            return exact_f64(units) / power;
        }
        self.rounded_f64()
    }

    /// `to_f64` of units or a power of ten not each an `f64` exactly.
    #[cold]
    fn rounded_f64(&self) -> f64 {
        if self.scale == 0 {
            return nearest_f64(self.units);
        }
        format!("{}e-{}", self.units, self.scale).parse().unwrap_or(f64::NAN)
    }

    /// Strip trailing fractional zeros so that 1.50 and 1.5 look the same,
    /// as equal numbers compare by algebraic value [X3.135-1986 §5.11 GR4].
    pub(crate) fn normalized(&self) -> (i128, u32) {
        let (mut u, mut s) = (self.units, self.scale);
        while s > 0 && u % RADIX_I128 == 0 {
            u /= RADIX_I128;
            s = s.saturating_sub(1);
        }
        (u, s)
    }
}

impl Decimal {
    /// The value with its sign reversed [X3.135-1986 §5.9 GR4]. Units stay
    /// within `MAX_EXACT_PRECISION` digits, so this never saturates.
    #[must_use]
    pub fn negated(self) -> Decimal {
        Decimal::new(0_i128.saturating_sub(self.units), self.scale)
    }
}

/// The powers of ten an `f64` holds exactly, 10^0 to 10^22, as 5^22 is
/// less than 2^53 and 5^23 is not.
const EXACT_POWERS: [f64; 23] =
    [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22];

/// The most units an `f64` holds exactly with every integer below, 2^53.
const EXACT_UNITS: u64 = 1 << f64::MANTISSA_DIGITS;

/// The `f64` nearest to `n`.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "RULES.md R-DEV-3: the nearest f64 is the intent, and std has no i128-to-f64 conversion function"
)]
fn nearest_f64(n: i128) -> f64 {
    n as f64
}

/// `n`, of at most `EXACT_UNITS` in magnitude, as the `f64` that holds it
/// exactly.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "RULES.md R-DEV-3: n is within 2^53, so the f64 holds it exactly, and std has no i64-to-f64 conversion function"
)]
#[inline]
fn exact_f64(n: i64) -> f64 {
    n as f64
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.units < 0 { "-" } else { "" };
        let digits = self.units.unsigned_abs().to_string();
        if self.scale == 0 {
            return write!(f, "{sign}{digits}");
        }
        // [DESIGN] No data type has a larger scale, so only a decimal built
        // directly (the fields are public) gets here. Padding it with zeros
        // could need gigabytes, so the power of ten is written out instead.
        if self.scale > MAX_EXACT_PRECISION {
            return write!(f, "{sign}{digits}E-{}", self.scale);
        }
        let s = usize::try_from(self.scale).unwrap_or(usize::MAX);
        let padded = format!("{:0>width$}", digits, width = s.saturating_add(1));
        let (int, frac) = padded.split_at(padded.len().saturating_sub(s));
        write!(f, "{sign}{int}.{frac}")
    }
}

// Unit tests of scale, digits and overflow of exact arithmetic, with the
// MC/DC cases written out (RULES.md R-TEST-1, R-COV-3).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [X3.135-1986 §5.9 GR6a] `fits` admits a value only if both its scale and its digits fit.
    ///
    /// Decision `scale_ok && digits_ok`. The MC/DC pair (TT→T, FT→F) shows
    /// `scale_ok`, and (TT→T, TF→F) shows `digits_ok`.
    #[test]
    fn fits_needs_scale_and_digits() {
        let d = Decimal::new(999, 2); // 9.99, of three digits and scale 2
        assert!(d.fits(3, 2)); // T T
        assert!(!d.fits(3, 1)); // F T, as scale 2 > 1
        assert!(!d.fits(2, 2)); // T F, as 999 needs 3 digits
    }

    /// Verifies: [DESIGN] `fits` of a precision past what 128 bits bound
    /// admits every value, the largest too, and does not overflow.
    #[test]
    fn fits_past_128_bits() {
        let most = Decimal::new(i128::MAX, 0);
        assert!(most.fits(39, 0) && most.fits(u32::MAX, 0));
        assert!(!most.fits(38, 0), "i128::MAX has 39 digits");
    }

    /// Verifies: [DESIGN] `normalized` strips fractional trailing zeros and nothing else.
    ///
    /// Loop decision `s > 0 && u % 10 == 0`. The MC/DC pair (TT, FT) shows
    /// `s > 0`, and (TT, TF) shows `u % 10 == 0`.
    #[test]
    fn normalized_strips_only_fractional_zeros() {
        assert_eq!(Decimal::new(150, 2).normalized(), (15, 1)); // T T, then T F
        assert_eq!(Decimal::new(10, 0).normalized(), (10, 0)); // F T, so integer zeros stay
        assert_eq!(Decimal::new(15, 1).normalized(), (15, 1)); // T F
    }

    /// Verifies: [X3.135-1986 §5.9 SR4b, GR6a] sums take scale max(s1, s2) and must fit
    /// `MAX_EXACT_PRECISION` digits (normal range and robustness).
    #[test]
    fn checked_add_scale_and_overflow() {
        let sum = Decimal::new(105, 1).checked_add(Decimal::new(1, 2)).map(|d| (d.units, d.scale));
        assert_eq!(sum.ok(), Some((1051, 2)));
        let max = Decimal::new(pow10(MAX_EXACT_PRECISION).unwrap() - 1, 0);
        assert_eq!(max.checked_add(Decimal::new(1, 0)).unwrap_err().code, Code::Data);
    }

    /// Verifies: [DESIGN] arithmetic on decimals built outside the limits (the
    /// fields are public) is a data exception, never an overflow panic.
    #[test]
    fn out_of_range_decimals_are_reported() {
        let huge = Decimal::new(i128::MAX, 0);
        let one = Decimal::new(1, 0);
        assert_eq!(huge.checked_add(one).unwrap_err().code, Code::Data);
        assert_eq!(huge.checked_add(Decimal::new(1, 1)).unwrap_err().code, Code::Data); // cannot rescale
        assert_eq!(Decimal::new(1, u32::MAX).checked_mul(Decimal::new(1, 1)).unwrap_err().code, Code::Data);
        assert_eq!(one.checked_div(Decimal::new(1, u32::MAX)).unwrap_err().code, Code::Data);
        assert_eq!(Decimal::new(i128::MIN, 0).checked_div(Decimal::new(-1, 0)).unwrap_err().code, Code::Data);
        assert_eq!(Decimal::new(-15, 40).to_string(), "-15E-40");
    }

    /// Verifies: [X3.135-1986 §5.11 GR4] comparison is by algebraic value, and
    /// [DESIGN] a decimal too large to rescale is still ordered, not a panic.
    #[test]
    fn cmp_value_rescales_or_falls_back() {
        assert_eq!(Decimal::new(150, 2).cmp_value(&Decimal::new(15, 1)), Ordering::Equal);
        assert_eq!(Decimal::new(i128::MAX, 0).cmp_value(&Decimal::new(1, 30)), Ordering::Greater);
    }

    /// Verifies: [DESIGN] RULES.md D1474. A decimal's `f64` is the one
    /// nearest its value, rounded once. Units and a power of ten each an
    /// `f64` exactly are divided, and any other is read from its digits.
    ///
    /// Decision `power.is_some() && units <= 2^53`, then `scale == 0`. The
    /// MC/DC pair (TT, FT) shows the power, 1E-23 against 1E-22, and (TT,
    /// TF) shows the units, 2^53 against 2^53 + 1 at scale 1, and -2^53
    /// is within as 2^53 is. Units are first taken as an `i64`, which only
    /// units past 2^53 fail, so that term adds no pair. A scale of 0 past
    /// 2^53 is cast. Regression test (R-TEST-7). It fails without the
    /// fix, where the units and the power were each rounded and then their
    /// quotient, so the values below were one place off.
    #[test]
    fn to_f64_rounds_once() {
        let cases: [(i128, u32, f64); 9] = [
            (1, 22, 1e-22),                                                                      // T T
            (1, 23, 1e-23),                                                                      // F T
            (13, 38, 1.3e-37),                                                                   // F T
            (9_007_199_254_740_992, 1, 900_719_925_474_099.2),                                   // T T
            (9_007_199_254_740_993, 1, 900_719_925_474_099.3),                                   // T F
            (-9_007_199_254_740_992, 1, -900_719_925_474_099.2),                                 // T T
            (20_062_827_503_801_437_255_781_353_093_375_376_325, 1, 2.006_282_750_380_143_9e36), // T F
            (-94_064_182_737_892_138_642_800_473_590_285_821_601, 2, -9.406_418_273_789_214e35), // T F
            (45_707_023_208_350_855_981_026_425_969_163_772_549, 38, 0.457_070_232_083_508_55),  // F T
        ];
        for (units, scale, nearest) in cases {
            assert_eq!(Decimal::new(units, scale).to_f64().to_bits(), nearest.to_bits(), "{units}E-{scale}");
        }
        assert_eq!(Decimal::new(i128::MAX, 0).to_f64().to_bits(), 1.701_411_834_604_692_3e38_f64.to_bits()); // scale 0
    }

    /// Verifies: [X3.135-1986 §5.9 GR5] a zero divisor is a data exception, whatever its scale.
    #[test]
    fn checked_div_by_zero() {
        for zero in [Decimal::new(0, 0), Decimal::new(0, 3)] {
            assert_eq!(Decimal::new(1, 0).checked_div(zero).unwrap_err().code, Code::Data);
        }
    }
}
