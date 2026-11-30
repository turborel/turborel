//! \[DESIGN\] (RULES.md D354) A comparison of a vector of exact numbers of
//! one scale with a constant, folded once into a comparison of their units,
//! as `Decimal::cmp_value` compares the two [X3.135-1986 §5.11 GR4]. A filter
//! over batches judges it (`exec/batch/judge/ints.rs`). So does a column
//! store's scan before it decodes the other columns
//! (`engine/columns/judged.rs`, RULES.md D360). Both fold alike.

use std::cmp::Ordering;

use crate::value::{CompOp, Value, pow10};

/// \[DESIGN\] (RULES.md D354) A comparison of integers of a scale with a
/// constant, folded to that scale. It is `u op c` of the units `u`, or true
/// of every row not null, or true of none, whatever its unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// `u op c`.
    Of(CompOp, i64),
    /// True of every row not null.
    All,
    /// True of none.
    None,
}

impl Bound {
    /// Whether it is true of the unit `u`, not null.
    pub fn holds(self, u: i64) -> bool {
        match self {
            Bound::Of(op, c) => holds(op, Some(u.cmp(&c))),
            Bound::All => true,
            Bound::None => false,
        }
    }
}

/// \[DESIGN\] (RULES.md D354) `v op constant` of an exact number `v` of
/// `scale`, folded once for a batch into a comparison of its units, as
/// `Decimal::cmp_value` compares the two [X3.135-1986 §5.11 GR4].
///
/// A constant of a smaller or equal scale is scaled up to the column's. One
/// of a greater scale has units `c` and `k = 10^(d - s)`. Then `<` is
/// `u < ceil(c/k)`, `<=` is `u <= floor(c/k)`, `>` is `u > floor(c/k)`, and
/// `>=` is `u >= ceil(c/k)`. If `k` does not divide `c`, `=` is true of none
/// and `<>` of every row not null. Else they are `u = c/k` and `u <> c/k`.
/// A bound past an `i64` is true of every row or of none, by its sign. None
/// if the constant is not an exact number, or is too large to scale.
pub fn rescaled_bound(scale: u32, op: CompOp, constant: &Value) -> Option<Bound> {
    let Value::Exact(d) = constant else { return None };
    if d.scale <= scale {
        let c = d.units.checked_mul(pow10(scale.checked_sub(d.scale)?)?)?;
        return Some(bounded(op, c));
    }
    let k = pow10(d.scale.checked_sub(scale)?)?;
    let (floor, rem) = (d.units.checked_div_euclid(k)?, d.units.checked_rem_euclid(k)?);
    let ceil = if rem == 0 { floor } else { floor.checked_add(1)? };
    Some(match (op, rem == 0) {
        (CompOp::Lt | CompOp::Ge, _) => bounded(op, ceil),
        (CompOp::Le | CompOp::Gt, _) | (CompOp::Eq | CompOp::Ne, true) => bounded(op, floor),
        (CompOp::Eq, false) => Bound::None,
        (CompOp::Ne, false) => Bound::All,
    })
}

/// `u op c` of units `u` and a bound `c` in 128 bits. A bound past an `i64`
/// is folded by its sign.
fn bounded(op: CompOp, c: i128) -> Bound {
    if let Ok(c) = i64::try_from(c) {
        return Bound::Of(op, c);
    }
    // Every unit is below a bound past the greatest, above one past the least.
    let below = c > 0;
    match op {
        CompOp::Lt | CompOp::Le => {
            if below {
                Bound::All
            } else {
                Bound::None
            }
        }
        CompOp::Gt | CompOp::Ge => {
            if below {
                Bound::None
            } else {
                Bound::All
            }
        }
        CompOp::Eq => Bound::None,
        CompOp::Ne => Bound::All,
    }
}

/// Whether `op` holds of an ordering. It holds of no ordering, which stands for a null or a value too large.
pub fn holds(op: CompOp, ordering: Option<Ordering>) -> bool {
    let Some(o) = ordering else { return false };
    match op {
        CompOp::Eq => o == Ordering::Equal,
        CompOp::Ne => o != Ordering::Equal,
        CompOp::Lt => o == Ordering::Less,
        CompOp::Le => o != Ordering::Greater,
        CompOp::Gt => o == Ordering::Greater,
        CompOp::Ge => o != Ordering::Less,
    }
}
