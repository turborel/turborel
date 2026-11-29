//! [ISO/IEC 9075-2:2023 §20.1 SR3-SR6] The item descriptor areas of a row
//! type's fields and of a collection type's element. Each is subordinate
//! to the one before it of a LEVEL one less, in the order SR5 implies. So
//! an item of TYPE ROW is followed by DEGREE items, each with its own, and
//! one of TYPE ARRAY or MULTISET by one. The type an item represents is
//! its own and theirs \[SR8\]. The value it gives a dynamic parameter is
//! its DATA, or for a row the values its fields' items give \[§20.11 GR6b
//! i 3\]. A value put in it goes to them as well \[§20.12 GR5e i\].

use std::sync::Arc;

use super::descriptor::{Descriptor, Item, code, exact};
use super::dynamic_error;
use crate::ast::DescriptorItem;
use crate::error::{Result, SqlError, SqlState};
use crate::value::types::{Field, MAX_ARRAY_CARDINALITY, MAX_TYPE_NESTING};
use crate::value::{DataType, Value};

/// [ISO/IEC 9075-2:2023 §20.5 GR4b] The error `msg` of a LEVEL that would
/// leave the items out of the order SR5 gives them (SQLSTATE 0700E), as
/// `rule` says.
fn invalid_level(rule: &str, msg: &str) -> SqlError {
    dynamic_error(SqlState::INVALID_LEVEL_VALUE, format!("[ISO/IEC 9075-2:2023 §20.5 {rule}] {msg}"))
}

/// [ISO/IEC 9075-2:2023 §20.10 GR6f, GR7] The items that describe a value
/// of type `t`, of the catalog `catalog`. First comes `top`, of LEVEL 0.
/// Then, if `nesting`, come the subordinate descriptors of `t` in the order
/// SR5 gives them.
pub(super) fn described(t: &DataType, top: Item, nesting: bool, catalog: &str) -> Vec<Item> {
    let mut items = vec![top];
    if nesting {
        subordinates(t, 0, catalog, &mut items);
    }
    items
}

/// Adds to `out` the subordinate descriptors of `t`, of an item of LEVEL
/// `level` \[§20.1 SR4, SR5\]. Each field of a row type, or the element of
/// an array or multiset type, gets an item of LEVEL `level` + 1 and
/// NULLABLE 1, then its own \[§20.10 GR7a, GR7c iii\]. A field's NAME is
/// its name, with UNNAMED 1 if the name was made for it. An element's NAME
/// is the empty string, with UNNAMED 1. Types nest at most
/// `MAX_TYPE_NESTING` deep, so `level` does too (RULES.md R-CF-6).
fn subordinates(t: &DataType, level: i64, catalog: &str, out: &mut Vec<Item>) {
    if usize::try_from(level).map_or(true, |l| l >= MAX_TYPE_NESTING) {
        return;
    }
    let below = level.saturating_add(1);
    let add = |part: &DataType, (name, unnamed): (&str, bool), into: &mut Vec<Item>| {
        let mut item = Item::described(part.clone(), Some(name), true, catalog);
        item.set_number(DescriptorItem::Level, below);
        item.set_number(DescriptorItem::Unnamed, i64::from(unnamed));
        into.push(item);
        subordinates(part, below, catalog, into);
    };
    match t {
        DataType::Row(r) => r.fields.iter().for_each(|f| add(&f.data_type, (&f.name, f.unnamed), out)),
        DataType::Array(a) => add(&a.element, ("", true), out),
        DataType::Multiset(m) => add(&m.element, ("", true), out),
        DataType::Distinct(_)
        | DataType::Character { .. }
        | DataType::Varying { .. }
        | DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Date
        | DataType::Time { .. }
        | DataType::Timestamp { .. }
        | DataType::Interval(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => {}
    }
}

impl Descriptor {
    /// Whether item `k`, of the first `bound`, is immediately subordinate
    /// to an item of LEVEL `level` \[§20.1 SR3\]. The caller makes sure it
    /// follows that item before any of LEVEL `level` or less.
    fn below(&self, k: i64, bound: i64, level: i64) -> bool {
        k <= bound && self.item(k).level() == level.saturating_add(1)
    }

    /// [ISO/IEC 9075-2:2023 §20.1 SR6, SR8] The type item `n`, of the first
    /// `bound`, represents with its subordinate items, if it is valid, and
    /// the number of the item after them, of the catalog `catalog`. An item
    /// of TYPE ROW needs DEGREE 1 or more and exactly that many immediately
    /// subordinate items, each valid \[SR6p\]. One of TYPE ARRAY needs a
    /// valid CARDINALITY and exactly one \[SR6q\]. One of TYPE MULTISET
    /// needs exactly one \[SR6r\]. Any other is as its own fields give it.
    pub(super) fn represented(&self, n: i64, bound: i64, catalog: &str) -> Option<(DataType, i64)> {
        self.represented_at(n, (bound, 0), catalog)
    }

    /// `represented`, `depth` deep in composite types, as deep as they nest
    /// at most (RULES.md R-CF-6).
    fn represented_at(&self, n: i64, (bound, depth): (i64, usize), catalog: &str) -> Option<(DataType, i64)> {
        if n < 1 || n > bound || depth > MAX_TYPE_NESTING {
            return None;
        }
        let item = self.item(n);
        let (level, deeper) = (item.level(), (bound, depth.saturating_add(1)));
        match item.code() {
            code::ROW => {
                let degree = usize::try_from(item.number(DescriptorItem::Degree)).ok().filter(|d| *d >= 1)?;
                let (mut fields, mut next) = (Vec::with_capacity(degree), n.saturating_add(1));
                for i in 1..=degree {
                    if !self.below(next, bound, level) {
                        return None;
                    }
                    let (data_type, after) = self.represented_at(next, deeper, catalog)?;
                    // A field's name has no part in the type's matching [SR7t].
                    let named = self.item(next).text(DescriptorItem::Name);
                    let unnamed = named.is_empty();
                    let name = if unnamed { format!("F{i}") } else { named };
                    fields.push(Field { name, data_type, unnamed });
                    next = after;
                }
                (!self.below(next, bound, level)).then(|| (DataType::row(fields), next))
            }
            code::ARRAY => {
                let max =
                    u32::try_from(item.number(DescriptorItem::Cardinality)).ok().filter(|m| (1..=MAX_ARRAY_CARDINALITY).contains(m))?;
                self.element(n, deeper, catalog).map(|(element, after)| (DataType::array(element, max), after))
            }
            code::MULTISET => self.element(n, deeper, catalog).map(|(element, after)| (DataType::multiset(element), after)),
            _ => item.data_type(catalog).map(|t| (t, n.saturating_add(1))),
        }
    }

    /// [ISO/IEC 9075-2:2023 §20.1 SR6q, SR6r] The element type that the one
    /// item immediately subordinate to item `n`, of a collection,
    /// represents at `depth`, of the first `bound`. Also the number of the
    /// item after it.
    fn element(&self, n: i64, (bound, depth): (i64, usize), catalog: &str) -> Option<(DataType, i64)> {
        let level = self.item(n).level();
        let first = n.saturating_add(1);
        if !self.below(first, bound, level) {
            return None;
        }
        let (element, after) = self.represented_at(first, (bound, depth), catalog)?;
        (!self.below(after, bound, level)).then_some((element, after))
    }

    /// [ISO/IEC 9075-2:2023 §20.11 GR5c, GR5d i; §20.12 GR4d, GR4e] Each of
    /// the first COUNT items of LEVEL 0, with the type it represents with
    /// its subordinate items. None unless every item is valid and is of
    /// LEVEL 0 or subordinate to one.
    pub(super) fn tops(&self, catalog: &str) -> Option<Vec<(i64, DataType)>> {
        let mut out = Vec::new();
        let mut n = 1_i64;
        while n <= self.count {
            if self.item(n).level() != 0 {
                return None;
            }
            let (t, next) = self.represented(n, self.count, catalog)?;
            out.push((n, t));
            n = next;
        }
        Some(out)
    }

    /// The numbers of the items immediately subordinate to item `n`, of
    /// type `t` as it represents it, among the first COUNT.
    fn immediate(&self, n: i64, t: &DataType, catalog: &str) -> Vec<(i64, DataType)> {
        let DataType::Row(r) = t else { return Vec::new() };
        let mut out = Vec::with_capacity(r.fields.len());
        let mut next = n.saturating_add(1);
        for f in &r.fields {
            out.push((next, f.data_type.clone()));
            next = self.represented(next, self.count, catalog).map_or(next, |(_, after)| after);
        }
        out
    }

    /// [ISO/IEC 9075-2:2023 §20.11 GR6b i 3] The associated value of item
    /// `n`, of type `t` as it represents it. It is null if INDICATOR is
    /// negative. Of TYPE ROW it is the row of its immediately subordinate
    /// items' values. Otherwise it is DATA. Types nest at most
    /// `MAX_TYPE_NESTING` deep, so this does too (RULES.md R-CF-6).
    ///
    /// # Errors
    ///
    /// SQLSTATE 07001 if a DATA it needs is undefined \[GR5d ii\].
    pub(super) fn associated(&self, n: i64, t: &DataType, catalog: &str) -> Result<Value> {
        let item = self.item(n);
        if item.number(DescriptorItem::Indicator) < 0 {
            return Ok(Value::Null);
        }
        if item.code() == code::ROW {
            let fields = self.immediate(n, t, catalog);
            let values = fields.iter().map(|(k, f)| self.associated(*k, f, catalog)).collect::<Result<Vec<_>>>()?;
            return Ok(Value::Row(Arc::from(values)));
        }
        let data = item.get(DescriptorItem::Data);
        if data.is_null() {
            let msg = format!("[ISO/IEC 9075-2:2023 §20.11 GR5d ii] the DATA of item {n} is undefined");
            return Err(dynamic_error(SqlState::USING_CLAUSE_MISMATCH, msg));
        }
        Ok(data)
    }

    /// [ISO/IEC 9075-2:2023 §20.12 GR5e i] Sets item `n`, of type `t` as it
    /// represents it, and its subordinate items to reflect `tv`, cast from
    /// `sv` of type `sdt`.
    ///
    /// A null row sets INDICATOR -1 in its item and in each subordinate
    /// item not subordinate to one of TYPE ARRAY. Another row puts each
    /// field in its item. Any other value sets INDICATOR -1 if null, or else
    /// 0 with DATA `tv` (`using::reflected`). A varying string also sets
    /// RETURNED_LENGTH and RETURNED_OCTET_LENGTH, and an array
    /// RETURNED_CARDINALITY. Types nest at most `MAX_TYPE_NESTING` deep, so
    /// this does too (RULES.md R-CF-6).
    pub(super) fn reflect(&mut self, n: i64, (t, catalog): (&DataType, &str), tv: &Value, (sv, sdt): (&Value, &DataType)) {
        let mut item = self.item(n);
        let fields = self.immediate(n, t, catalog);
        if item.code() != code::ROW {
            super::using::reflected(&mut item, (tv, t), (sv, sdt));
            self.items.insert(n, item);
            return;
        }
        // [DESIGN] Its own INDICATOR says whether the row is null, so a row
        // put after a null one is not taken for null.
        item.set(DescriptorItem::Indicator, exact(if tv.is_null() { -1 } else { 0 }));
        self.items.insert(n, item);
        let part = |v: &Value, i: usize| if let Value::Row(f) = v { f.get(i).cloned().unwrap_or(Value::Null) } else { Value::Null };
        let types: Vec<DataType> =
            if let DataType::Row(r) = sdt { r.fields.iter().map(|f| f.data_type.clone()).collect() } else { Vec::new() };
        for (i, (k, f)) in fields.iter().enumerate() {
            let its = types.get(i).cloned().unwrap_or_else(|| f.clone());
            self.reflect(*k, (f, catalog), &part(tv, i), (&part(sv, i), &its));
        }
    }

    /// Whether item `n` is subordinate to an item of TYPE ARRAY or MULTISET
    /// [§20.1 SR3].
    pub(super) fn under_collection(&self, n: i64) -> bool {
        let mut level = self.item(n).level();
        for k in (1..n).rev() {
            let item = self.item(k);
            if item.level() < level {
                if [code::ARRAY, code::MULTISET].contains(&item.code()) {
                    return true;
                }
                level = item.level();
            }
            if level <= 0 {
                break;
            }
        }
        false
    }

    /// [ISO/IEC 9075-2:2023 §20.5 GR4b] Checks that LEVEL `v` may be set in
    /// item `n`. The first item takes 0. Another takes one more than LEVEL
    /// `k` of the item before it if that one is of TYPE ROW, ARRAY or
    /// MULTISET. Otherwise it takes no more than `k`, as `rows_closed`
    /// checks.
    ///
    /// # Errors
    ///
    /// SQLSTATE 0700E if it may not.
    pub(super) fn level_may_be(&self, n: i64, v: i64) -> Result<()> {
        if n <= 1 {
            return if v == 0 {
                Ok(())
            } else {
                Err(invalid_level("GR4b i", &format!("LEVEL {v} is set in the first item, whose LEVEL is 0")))
            };
        }
        let previous = self.item(n.saturating_sub(1));
        let k = previous.level();
        if v == k.saturating_add(1) {
            return if [code::ROW, code::ARRAY, code::MULTISET].contains(&previous.code()) {
                Ok(())
            } else {
                Err(invalid_level("GR4b ii 1", &format!("LEVEL {v} follows an item of LEVEL {k} of TYPE not ROW, ARRAY or MULTISET")))
            };
        }
        if v > k.saturating_add(1) || v < 0 {
            return Err(invalid_level("GR4b ii 2", &format!("LEVEL {v} follows an item of LEVEL {k}")));
        }
        self.rows_closed(n, v)
    }

    /// [ISO/IEC 9075-2:2023 §20.5 GR4b ii 3] Checks item `n` set to LEVEL
    /// `v`, no more than that of the item before it.
    ///
    /// Each item of TYPE ROW of LEVEL `v` or more that the item before is
    /// subordinate to must have its DEGREE of fields before `n` \[A\]. The
    /// rule names the rows of LEVEL more than `v`. Yet `n` also closes the
    /// one of LEVEL `v`, so that is checked too. If `v` is more than 0, the
    /// item of LEVEL `v` - 1 that `n` is then a field of must be of TYPE ROW
    /// and have fewer fields \[B\]. The rule names the LEVEL of the item
    /// before `n`, which no item it is subordinate to has, so `v` - 1 is
    /// read for it.
    ///
    /// # Errors
    ///
    /// SQLSTATE 0700E if either fails.
    fn rows_closed(&self, n: i64, v: i64) -> Result<()> {
        let mut level = self.item(n.saturating_sub(1)).level();
        let mut parent_found = v == 0;
        for k in (1..n).rev() {
            let item = self.item(k);
            if item.level() >= level {
                continue;
            }
            level = item.level();
            let fields = (k.saturating_add(1)..n).filter(|&j| self.item(j).level() == level.saturating_add(1)).count();
            let degree = usize::try_from(item.number(DescriptorItem::Degree)).unwrap_or(0);
            let row = item.code() == code::ROW;
            if row && level >= v && fields != degree {
                let msg = format!("LEVEL {v} closes the row of item {k} after {fields} of its DEGREE {degree} fields");
                return Err(invalid_level("GR4b ii 3 A", &msg));
            }
            if level == v.saturating_sub(1) && v > 0 {
                if !row || fields >= degree {
                    return Err(invalid_level("GR4b ii 3 B", &format!("item {n} of LEVEL {v} is no field of item {k}")));
                }
                parent_found = true;
            }
            if level <= 0 {
                break;
            }
        }
        if parent_found {
            Ok(())
        } else {
            Err(invalid_level("GR4b ii 3 B", &format!("no item of LEVEL {} comes before item {n}", v.saturating_sub(1))))
        }
    }
}
