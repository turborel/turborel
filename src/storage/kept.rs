//! \[DESIGN\] Index entries an update keeps (RULES.md D443). Of a version
//! superseded, these are the columns its successor holds unchanged. An index
//! whose key reads only those shares one entry between the two. The update
//! does not add it, and collection does not take it back.

use std::sync::Arc;

use crate::error::Result;
use crate::txn::Timestamp;
use crate::value::Value;
use crate::value::lob::{Lob, Part};
use crate::value::types::MAX_TYPE_NESTING;

use super::{Row, RowId};

/// \[DESIGN\] What a version kept, of one collection removes or a checkpoint
/// finds awaiting collection. It names the commit that superseded it, and the
/// columns its successor holds unchanged, as bits by position below
/// `COLUMN_BITS` (`TableStorage::keep_entries`). A column not compared has no
/// bit, nor does one past the last bit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Kept {
    /// The commit timestamp of the transaction that superseded it.
    pub at: Timestamp,
    /// The columns kept, a bit each.
    pub unchanged: u64,
}

/// \[DESIGN\] The columns a mask of `Kept::unchanged` has a bit for, which
/// are those at positions below it. An index reading a column past them
/// shares no entry.
pub const COLUMN_BITS: usize = 64;

/// \[DESIGN\] Where a collection gives each version it removes, with its row
/// id, its row and what its successor kept. It answers whether every index
/// entry of it is gone (`TableStorage::gc`).
pub type Removed<'a> = &'a mut dyn Removal;

/// \[DESIGN\] What a collection does with each version it removes. The row
/// of one it `needs` is read and given to `removed`. One it does not need
/// shares every entry with its successor, so it is not read, and its entries
/// count as gone (RULES.md D750).
pub trait Removal {
    /// Whether a version its successor `kept` has entries of its own to
    /// take back, so its row is read. By default every one has.
    fn needs(&self, _kept: Kept) -> bool {
        true
    }

    /// The columns of a row read for it, which are those its entries' keys
    /// read (RULES.md D751). The others are left null. The default is all.
    fn columns(&self) -> Option<&[usize]> {
        None
    }

    /// Takes back the entries of row `id`, the row of a version removed,
    /// that its successor did not keep (`kept`). It returns whether every
    /// one is gone.
    fn removed(&mut self, id: RowId, row: Row, kept: Kept) -> bool;
}

/// Every version's row is read and given to the function.
impl<F: FnMut(RowId, Row, Kept) -> bool> Removal for F {
    fn removed(&mut self, id: RowId, row: Row, kept: Kept) -> bool {
        self(id, row, kept)
    }
}

/// \[DESIGN\] A removal that reads only the versions `needs` says, of
/// their rows only the `columns` it gives, and gives them to `removed`
/// (`Removal`).
pub struct Needed<'c, N, R> {
    /// As `Removal::needs`.
    pub needs: N,
    /// As `Removal::columns`.
    pub columns: &'c dyn Fn() -> Option<&'c [usize]>,
    /// As `Removal::removed`.
    pub removed: R,
}

impl<N: Fn(Kept) -> bool, R: FnMut(RowId, Row, Kept) -> bool> Removal for Needed<'_, N, R> {
    fn needs(&self, kept: Kept) -> bool {
        (self.needs)(kept)
    }

    fn columns(&self) -> Option<&[usize]> {
        (self.columns)()
    }

    fn removed(&mut self, id: RowId, row: Row, kept: Kept) -> bool {
        (self.removed)(id, row, kept)
    }
}

/// \[DESIGN\] The versions awaiting collection, read as they are pulled,
/// each with what its successor kept (`TableStorage::garbage`).
pub type Garbage = Box<dyn Iterator<Item = Result<(RowId, Row, Kept)>> + Send>;

/// The bit of column `c` in a mask of `Kept::unchanged`. A column past the last bit has none.
pub fn column_bit(c: usize) -> Option<u64> {
    (c < COLUMN_BITS).then(|| 1u64.checked_shl(u32::try_from(c).unwrap_or(u32::MAX))).flatten()
}

/// The columns of `columns` that `old` and `new`, two versions of a row,
/// hold the same value in, as written out. Such a value is identical in
/// every part, so every key made of it is too (RULES.md D92, D443).
pub fn unchanged(old: &Row, new: &Row, columns: u64) -> u64 {
    let mut kept = 0;
    for at in 0..COLUMN_BITS {
        let Some(bit) = column_bit(at).filter(|bit| columns & bit != 0) else { continue };
        if let (Some(a), Some(b)) = (old.get(at), new.get(at))
            && same(a, b)
        {
            kept |= bit;
        }
    }
    kept
}

/// Whether `a` and `b` are one value as written out. Each is compared by
/// its parts, not as a comparison of SQL compares. So an exact number of
/// another scale, or a float's other zero, is not the same.
pub fn same(a: &Value, b: &Value) -> bool {
    same_within(a, b, 0)
}

/// Whether `a` and `b`, `depth` deep within arrays, multisets, rows and
/// structured values, are one value as written out (`same`). Past
/// `MAX_TYPE_NESTING` none is (R-CF-6). That costs only an entry not shared.
fn same_within(a: &Value, b: &Value, depth: usize) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Char(x), Value::Char(y)) => x == y,
        (Value::Exact(x), Value::Exact(y)) => (x.units, x.scale) == (y.units, y.scale),
        (Value::Approx(x), Value::Approx(y)) => x.to_bits() == y.to_bits(),
        (Value::DecFloat(x), Value::DecFloat(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Datetime(x), Value::Datetime(y)) => x == y,
        (Value::Interval(x), Value::Interval(y)) => x == y,
        (Value::Binary(x), Value::Binary(y)) | (Value::Reference(x), Value::Reference(y)) => x == y,
        (Value::Json(x), Value::Json(y)) => x == y,
        (Value::Lob(x), Value::Lob(y)) => same_lob(x, y),
        (Value::Xml(x), Value::Xml(y)) => x.lob().ok().zip(y.lob().ok()).is_some_and(|(p, q)| same_lob(&p, &q)),
        (Value::Array(x), Value::Array(y)) | (Value::Multiset(x), Value::Multiset(y)) | (Value::Row(x), Value::Row(y)) => {
            all_same(x, y, depth)
        }
        (Value::Structured(x), Value::Structured(y)) => x.of == y.of && all_same(&x.attributes, &y.attributes, depth),
        (Value::Extension(x), Value::Extension(y)) => x.kind.name() == y.kind.name() && x.bytes == y.bytes,
        (_, _) => false,
    }
}

/// Whether `x` and `y`, values `depth` deep, are as many and each the same.
fn all_same(x: &[Value], y: &[Value], depth: usize) -> bool {
    depth < MAX_TYPE_NESTING && x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_within(a, b, depth.saturating_add(1)))
}

/// Whether large objects `x` and `y` are of one kind and of the same parts.
/// A slice is the same only of the same source, at the same place.
fn same_lob(x: &Lob, y: &Lob) -> bool {
    x.kind() == y.kind() && x.parts().len() == y.parts().len() && x.parts().iter().zip(y.parts()).all(|(p, q)| same_part(p, q))
}

/// Whether parts `p` and `q` of large objects are the same.
fn same_part(p: &Part, q: &Part) -> bool {
    match (p, q) {
        (Part::Inline(left, left_chars), Part::Inline(right, right_chars)) => left == right && left_chars == right_chars,
        (Part::Slice(left), Part::Slice(right)) => {
            Arc::ptr_eq(&left.source, &right.source)
                && (left.octet, left.char, left.octets, left.chars) == (right.octet, right.char, right.octets, right.chars)
        }
        (Part::Locator(left), Part::Locator(right)) => left == right,
        (Part::Reference(left), Part::Reference(right)) => left == right,
        (_, _) => false,
    }
}

// Unit tests of the comparison by column (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Decimal;

    /// Verifies: [DESIGN] RULES.md D443. A column is kept only when both
    /// versions hold one value as written out. An exact number of another
    /// scale, a float's other zero, or a column not asked about is not.
    #[test]
    fn columns_are_kept_only_when_written_alike() {
        let old = vec![
            Value::Exact(Decimal { units: 10, scale: 1 }),
            Value::Approx(0.0),
            Value::Char("a".into()),
            Value::Null,
            Value::Bool(true),
        ];
        let new = vec![
            Value::Exact(Decimal { units: 100, scale: 2 }),
            Value::Approx(-0.0),
            Value::Char("a".into()),
            Value::Null,
            Value::Bool(true),
        ];
        assert_eq!(unchanged(&old, &new, 0b1_1111), 0b1_1100);
        assert_eq!(unchanged(&old, &new, 0b0_0100), 0b0_0100);
        assert_eq!(unchanged(&old, &old, 0b1_1111), 0b1_1111);
        assert_eq!(unchanged(&old, &new[..2].to_vec(), 0b1_1111), 0);
        assert_eq!(column_bit(63), Some(1_u64 << 63_u32));
        assert_eq!(column_bit(COLUMN_BITS), None);
    }

    /// Verifies: [DESIGN] RULES.md D443. Values of the other types are the
    /// same only when written alike, compared by their parts. Rows and
    /// arrays are the same when each field is. A large object is the same
    /// of the same octets. Values of two types are never the same. They were
    /// once compared by their debugging text.
    #[test]
    fn values_of_every_type_are_compared_by_their_parts() {
        let row = |x: f64| Value::Row(Arc::from(vec![Value::Bool(true), Value::Approx(x)]));
        assert!(same(&row(1.0_f64), &row(1.0_f64)) && !same(&row(0.0_f64), &row(-0.0_f64)));
        let array = |n: i128| Value::Array(Arc::from(vec![Value::Exact(Decimal::new(n, 0))]));
        assert!(same(&array(3_i128), &array(3_i128)) && !same(&array(3_i128), &array(4_i128)));
        assert!(!same(&row(1.0_f64), &Value::Multiset(Arc::from(vec![Value::Bool(true), Value::Approx(1.0_f64)]))));
        let lob = |text: &str| Value::Lob(Lob::of_text(text));
        assert!(same(&lob("ab"), &lob("ab")) && !same(&lob("ab"), &lob("ac")));
        assert!(!same(&Value::Lob(Lob::of_octets(b"ab")), &lob("ab")), "another kind");
        assert!(!same(&Value::Bool(false), &Value::Null));
    }
}
