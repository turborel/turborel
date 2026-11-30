//! The functions of arrays [ISO/IEC 9075-2:2023 §6.25, §6.31, §6.47,
//! §6.48, §6.49, §10.9, §15.5], their names no key words of SQL-92. Each
//! is bound by the binder as its syntax is read, not registered, and
//! called as any function is (RULES.md D68).

use std::cmp::Ordering;
use std::sync::Arc;

use super::strings::whole;
use super::{Accumulator, AggregateFunction, ScalarFunction};
use crate::error::{Code, Result, SqlError, SqlState, fail, fail_with};
use crate::value::collation::CollationRef;
use crate::value::types::array::with_element;
use crate::value::types::composite::unordered;
use crate::value::types::{MAX_ARRAY_CARDINALITY, RowType};
use crate::value::{DataType, Decimal, SortOrder, Value};

/// [ISO/IEC 9075-2:2023 §6.31] `<cardinality expression>`'s name.
pub const CARDINALITY: &str = "CARDINALITY";
/// [ISO/IEC 9075-2:2023 §6.31] `<max cardinality expression>`'s name.
pub const ARRAY_MAX_CARDINALITY: &str = "ARRAY_MAX_CARDINALITY";
/// [ISO/IEC 9075-2:2023 §6.48] `<trim array function>`'s name.
pub const TRIM_ARRAY: &str = "TRIM_ARRAY";
/// [ISO/IEC 9075-2:2023 §10.9] `<array aggregate function>`'s name.
pub const ARRAY_AGG: &str = "ARRAY_AGG";

/// The names the calls of the functions here show.
pub const ARRAY: &str = "ARRAY";
/// The name an `<array element reference>` shows [ISO/IEC 9075-2:2023 §6.25].
pub const ARRAY_ELEMENT: &str = "ARRAY ELEMENT";
const ASSIGN_ELEMENT: &str = "ARRAY ELEMENT ASSIGNMENT";
const ARRAY_CONCATENATION: &str = "ARRAY CONCATENATION";

/// \[DESIGN\] The operations on arrays a compiled program recognises, to
/// run `A || ARRAY[x]` assigned to `A` in place (RULES.md D914).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayOperation {
    /// `<array value constructor by enumeration>` [ISO/IEC 9075-2:2023 §6.49].
    Constructor,
    /// `<array concatenation>` [ISO/IEC 9075-2:2023 §6.47].
    Concatenation,
}

/// IL008 as a count.
fn most() -> usize {
    usize::try_from(MAX_ARRAY_CARDINALITY).unwrap_or(usize::MAX)
}

/// The elements of `v`, an array. None if it is null.
fn elements<'v>(v: Option<&'v Value>, of: &str) -> Result<Option<&'v Arc<[Value]>>> {
    match v {
        Some(Value::Array(a)) => Ok(Some(a)),
        None | Some(Value::Null) => Ok(None),
        Some(_) => fail(Code::Api, format!("[DESIGN] {of} was given a value not an array")),
    }
}

/// [ISO/IEC 9075-2:2023 §6.25 GR2b, §6.48 GR2c, GR2g] data exception,
/// array element error.
fn element_error<T>(rule: &str, what: &str) -> Result<T> {
    fail_with(Code::Data, SqlState::ARRAY_ELEMENT_ERROR, format!("[ISO/IEC 9075-2:2023 {rule}] {what}"))
}

/// [ISO/IEC 9075-2:2023 §6.49 GR2] `<array value constructor by
/// enumeration>`. It makes its elements, each already cast to the element
/// type, an array.
pub struct ArrayOf(pub DataType);

impl ScalarFunction for ArrayOf {
    fn name(&self) -> &str {
        ARRAY
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.0.clone())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        Ok(Value::Array(args.into()))
    }
    /// Its elements are cast as bound and their number checked then
    /// \[§6.49 SR2\], so a call makes the array of them and raises none
    /// (RULES.md D774).
    fn raise_free(&self) -> bool {
        true
    }
    fn array_operation(&self) -> Option<ArrayOperation> {
        Some(ArrayOperation::Constructor)
    }
}

/// [ISO/IEC 9075-2:2023 §6.25] `<array element reference>`. It is null if
/// the array or the position is \[GR1\]. It is the element at a position
/// from 1 to the cardinality \[GR2a\]. Else it raises array element error
/// \[GR2b\].
pub struct ElementOf(pub DataType);

impl ScalarFunction for ElementOf {
    fn name(&self) -> &str {
        ARRAY_ELEMENT
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.0.clone())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        let (Some(array), Some(i)) = (elements(args.first(), ARRAY_ELEMENT)?, whole(args.get(1))?) else { return Ok(Value::Null) };
        let at = usize::try_from(i).ok().and_then(|i| i.checked_sub(1));
        match at.and_then(|at| array.get(at)) {
            Some(e) => Ok(e.clone()),
            None => element_error("§6.25 GR2b", &format!("no element {i} is in an array of {} elements", array.len())),
        }
    }
}

/// [ISO/IEC 9075-2:2023 §6.31 GR1b, GR7] `<cardinality expression>`, the
/// number of elements, null of a null array or multiset.
pub struct CardinalityOf(pub DataType);

impl ScalarFunction for CardinalityOf {
    fn name(&self) -> &str {
        CARDINALITY
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.0.clone())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        let counted =
            if let Some(Value::Multiset(m)) = args.first() { Some(m.len()) } else { elements(args.first(), CARDINALITY)?.map(|a| a.len()) };
        Ok(counted.map_or(Value::Null, |n| Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX), 0))))
    }
}

/// [ISO/IEC 9075-2:2023 §6.48 GR2] `<trim array function>`, the array
/// without its last NV elements. It is null if either is null. It raises
/// an array element error if NV is negative or more than the cardinality.
pub struct TrimArrayOf(pub DataType);

impl ScalarFunction for TrimArrayOf {
    fn name(&self) -> &str {
        TRIM_ARRAY
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.0.clone())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        // [GR2b, GR2c] The number is judged first, as its rules come first.
        let Some(n) = whole(args.get(1))? else { return Ok(Value::Null) };
        if n < 0 {
            return element_error("§6.48 GR2c", &format!("{n} elements are trimmed"));
        }
        let Some(array) = elements(args.first(), TRIM_ARRAY)? else { return Ok(Value::Null) };
        let kept = usize::try_from(n).ok().and_then(|n| array.len().checked_sub(n));
        match kept.and_then(|k| array.get(..k)) {
            Some(kept) => Ok(Value::Array(kept.into())),
            None => element_error("§6.48 GR2g", &format!("{n} elements are trimmed from an array of {}", array.len())),
        }
    }
}

/// [ISO/IEC 9075-2:2023 §6.47 GR2] `<array concatenation>`. It is null if
/// either is. Else it raises array data, right truncation if the elements
/// of both are more than IL008. Else it is the elements of the first, then
/// the second's.
pub struct ArrayConcatenation(pub DataType);

impl ScalarFunction for ArrayConcatenation {
    fn name(&self) -> &str {
        ARRAY_CONCATENATION
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.0.clone())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        let (Some(a), Some(b)) = (elements(args.first(), ARRAY_CONCATENATION)?, elements(args.get(1), ARRAY_CONCATENATION)?) else {
            return Ok(Value::Null);
        };
        let total = a.len().saturating_add(b.len());
        if total > most() {
            return crate::value::types::array::truncated("§6.47 GR2b", total, MAX_ARRAY_CARDINALITY);
        }
        Ok(Value::Array(a.iter().chain(b.iter()).cloned().collect()))
    }
    fn array_operation(&self) -> Option<ArrayOperation> {
        Some(ArrayOperation::Concatenation)
    }
}

/// [ISO/IEC 9075-2:2023 §15.5 GR3b i] The array an `<update target>` of
/// an element leaves. It is called with the target array, the position and
/// the value, the value already assigned to the element type. It gives the
/// array with the element at the position replaced, or extended with nulls
/// up to it past the cardinality, within the maximum cardinality `.1`.
pub struct AssignElement(pub DataType, pub u32);

impl ScalarFunction for AssignElement {
    fn name(&self) -> &str {
        ASSIGN_ELEMENT
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.0.clone())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        let (array, value) = (args.first().unwrap_or(&Value::Null), args.get(2).cloned().unwrap_or(Value::Null));
        with_element(array, whole(args.get(1))?, (self.1, value), ("§15.5 GR3b i 1", "§15.5 GR3b i 4"))
    }
}

/// [ISO/IEC 9075-2:2023 §10.9 GR12] ARRAY_AGG. Its argument is a row of
/// the value and its sort keys, so no null is removed before it \[NOTE
/// 528\]. Each key orders in its direction, its nulls placed by its null
/// ordering, as ORDER BY orders [§10.10], by its collation if it has one.
/// Of `<array value constructor by query>` [§6.49 GR3], no rows make an
/// empty array.
pub struct ArrayAggregate {
    /// Per sort key, its direction and null ordering.
    pub orders: Vec<SortOrder>,
    /// Per sort key, the collation it orders by, if not the default.
    pub collations: Vec<Option<CollationRef>>,
    /// Whether it is an `<array value constructor by query>`'s.
    pub by_query: bool,
}

impl AggregateFunction for ArrayAggregate {
    fn name(&self) -> &str {
        ARRAY_AGG
    }
    /// [ISO/IEC 9075-2:2023 §10.9 SR13] An array of the value's type, of
    /// IL008's maximum cardinality.
    fn result_type(&self, arg: Option<DataType>) -> Result<DataType> {
        match arg {
            Some(DataType::Row(r)) => {
                ordered_keys(&r, ARRAY_AGG)?;
                let value = r.fields.first().map(|f| f.data_type.clone());
                value.map(|t| DataType::array(t, MAX_ARRAY_CARDINALITY)).ok_or_else(no_argument)
            }
            Some(_) | None => Err(no_argument()),
        }
    }
    fn accumulator(&self, _: DataType) -> Box<dyn Accumulator> {
        let (orders, collations) = (self.orders.clone(), self.collations.clone());
        Box::new(Gathered { rows: Vec::new(), orders, collations, by_query: self.by_query })
    }
    fn label_suffix(&self) -> String {
        order_suffix(&self.orders, &self.collations)
    }
}

/// [ISO/IEC 9075-2:2023 §9.14 SR2f, SR3] That no sort key of `row`, a
/// value and its sort keys as `name`, ARRAY_AGG or XMLAGG, gathers them,
/// is LOB-ordered, array-ordered or of another type compared for
/// equality alone.
///
/// # Errors
///
/// SQLCODE -103 if one is.
pub(crate) fn ordered_keys(row: &RowType, name: &str) -> Result<()> {
    let Some((key, these)) = row.fields.iter().skip(1).find_map(|f| Some((&f.data_type, unordered(&f.data_type)?))) else {
        return Ok(());
    };
    fail(
        Code::SyntaxRule,
        format!("[ISO/IEC 9075-2:2023 §9.14 SR3] {name} orders by values of {key}, and {these} are compared for equality alone"),
    )
}

/// The ORDER BY of an aggregate of a value and its sort keys, as ARRAY_AGG
/// and XMLAGG gather them. It shows its keys' directions, null orderings
/// and collations, by their places in its row. It is nothing of no keys.
pub(crate) fn order_suffix(orders: &[SortOrder], collations: &[Option<CollationRef>]) -> String {
    let keys = orders.iter().zip(collations).enumerate().map(|(i, (order, collation))| {
        let collated = collation.as_ref().map_or_else(String::new, |c| format!(" COLLATE {}", c.collation.name()));
        let down = if order.descending { " DESC" } else { "" };
        format!("{}{collated}{down}{}", i.saturating_add(2), order.null_suffix())
    });
    let keys: Vec<String> = keys.collect();
    if keys.is_empty() { String::new() } else { format!(" ORDER BY {}", keys.join(", ")) }
}

fn no_argument() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] ARRAY_AGG was bound without its row of a value and sort keys")
}

/// The rows of value and keys so far, each key as its collation orders it.
struct Gathered {
    rows: Vec<Arc<[Value]>>,
    orders: Vec<SortOrder>,
    collations: Vec<Option<CollationRef>>,
    by_query: bool,
}

/// [ISO/IEC 9075-2:2023 §10.10] How two rows of a value and its sort
/// keys, as ARRAY_AGG and XMLAGG gather them, order by their keys.
pub(crate) fn by_keys(a: &[Value], b: &[Value], orders: &[SortOrder]) -> Ordering {
    let keys = a.iter().zip(b).skip(1).zip(orders);
    keys.map(|((x, y), order)| order.cmp(x, y)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
}

/// `row`, a value and its sort keys, each key by its collation's sort
/// key, if it has one, so `by_keys` orders it so.
pub(crate) fn keyed(row: &Arc<[Value]>, collations: &[Option<CollationRef>]) -> Result<Arc<[Value]>> {
    if collations.iter().all(Option::is_none) {
        return Ok(Arc::clone(row));
    }
    let keyed = row.iter().enumerate().map(|(i, part)| {
        let collation = i.checked_sub(1).and_then(|k| collations.get(k)).and_then(Option::as_ref);
        collation.map_or_else(|| Ok(part.clone()), |c| c.sort_key(part))
    });
    keyed.collect()
}

impl Accumulator for Gathered {
    /// [ISO/IEC 9075-2:2023 §10.9 GR12e] It raises array data, right
    /// truncation past IL008, as soon as it is passed, so it holds no more.
    fn update(&mut self, v: &Value) -> Result<()> {
        let Value::Row(row) = v else { return Err(no_argument()) };
        if self.rows.len() >= most() {
            let rule = if self.by_query { "§6.49 GR3b" } else { "§10.9 GR12e" };
            return crate::value::types::array::truncated(rule, self.rows.len().saturating_add(1), MAX_ARRAY_CARDINALITY);
        }
        self.rows.push(keyed(row, &self.collations)?);
        Ok(())
    }
    /// [ISO/IEC 9075-2:2023 §10.9 GR12g] Null of no rows. Else the values,
    /// ordered by their keys \[GR12c\], stably.
    fn finish(&self) -> Result<Value> {
        if self.rows.is_empty() && !self.by_query {
            return Ok(Value::Null);
        }
        let mut rows: Vec<&Arc<[Value]>> = self.rows.iter().collect();
        rows.sort_by(|a, b| by_keys(a, b, &self.orders));
        Ok(Value::Array(rows.into_iter().map(|r| r.first().cloned().unwrap_or(Value::Null)).collect()))
    }
}

// Unit tests of the types the functions report, and of the maximum cardinality.
#[cfg(test)]
mod tests;
