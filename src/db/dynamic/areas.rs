//! [ISO/IEC 9075:1992 §17.2-§17.5] The statements of SQL descriptor areas.
//! They are ALLOCATE, DEALLOCATE, GET and SET DESCRIPTOR. DESCRIBE's
//! filling of one is here too \[§17.9 GR2-GR4\].

use super::descriptor::{Descriptor, Item, code, exact, is_text, matches};
use super::{Name, dynamic_error, field_whole, past_index, value_of, whole};
use crate::ast::{
    DescriptorItem, ExtendedName, GetDescriptor, HeaderItem, ParameterSpecification, Scope, SetDescriptor, TargetKind, ValueSpecification,
};
use crate::db::assignment::target_type;
use crate::db::{Completion, Session};
use crate::error::{At, Code, Result, SqlError, SqlState};
use crate::params::Params;
use crate::value::{DEFAULT_DECFLOAT_PRECISION, DEFAULT_EXACT_PRECISION, DOUBLE_PRECISION, DataType, Value, assign};

/// [ISO/IEC 9075:1992 §17.2 SR2] The `<occurrences>` of an SQL descriptor
/// area allocated without WITH MAX. It is implementation-defined and
/// greater than 0.
pub(crate) const DEFAULT_OCCURRENCES: i64 = 100;
/// [ISO/IEC 9075:1992 §17.2 GR3] The most `<occurrences>` an SQL
/// descriptor area may have, which is implementation-defined.
pub(crate) const MAX_OCCURRENCES: i64 = 1_000;
/// [ISO/IEC 9075:1992 §17.2 GR3] The most SQL descriptor areas a session
/// has allocated at one time, which is implementation-defined. One more is
/// valid SQL beyond a limit (RULES.md D18).
pub(crate) const MAX_DESCRIPTORS: usize = 64;

/// [ISO/IEC 9075:1992 §17.5 GR4; ISO/IEC 9075-2:2023 §20.5 GR3] The order
/// a `<set descriptor statement>` assigns its fields in.
const SET_ORDER: [DescriptorItem; 18] = [
    DescriptorItem::Level,
    DescriptorItem::Name,
    DescriptorItem::Type,
    DescriptorItem::DatetimeIntervalCode,
    DescriptorItem::DatetimeIntervalPrecision,
    DescriptorItem::Precision,
    DescriptorItem::Scale,
    DescriptorItem::CharacterSetCatalog,
    DescriptorItem::CharacterSetSchema,
    DescriptorItem::CharacterSetName,
    DescriptorItem::CollationCatalog,
    DescriptorItem::CollationSchema,
    DescriptorItem::CollationName,
    DescriptorItem::Length,
    DescriptorItem::Indicator,
    DescriptorItem::Degree,
    DescriptorItem::Cardinality,
    DescriptorItem::Data,
];

/// The fractional second's precision TIMESTAMP takes when
/// DATETIME_INTERVAL_CODE is set \[§17.5 GR5i ii\].
const TIMESTAMP_PRECISION: i64 = 6;
/// The fractional second's precision of an interval ending in SECOND when
/// DATETIME_INTERVAL_CODE is set \[§17.5 GR5j i\].
const SECOND_PRECISION: i64 = 6;
/// The leading field precision of an interval \[§17.5 GR5d, GR5j\].
const LEADING_PRECISION: i64 = 2;

/// The Table 20 codes of the `<interval qualifier>`s that end in SECOND
/// [§17.5 GR5j i].
const TO_SECOND: [i64; 4] = [6, 10, 12, 13];

/// The Table 19 codes of TIMESTAMP and TIMESTAMP WITH TIME ZONE [§17.5
/// GR5i ii].
const TIMESTAMPS: [i64; 2] = [3, 5];

/// [ISO/IEC 9075:1992 §17.3 GR1, §17.4 GR1, §17.5 GR1, §17.9 GR2] The
/// error that no SQL descriptor area named `name` is allocated, as `rule`
/// says.
fn not_allocated(name: &Name, rule: &str) -> SqlError {
    dynamic_error(SqlState::INVALID_DESCRIPTOR_NAME, format!("[ISO/IEC 9075:1992 {rule}] no SQL descriptor area '{name}' is allocated"))
}

/// [ISO/IEC 9075:1992 §17.4 GR3, §17.5 GR2] The error, as `rule` says, that
/// `n` is not the number of an item descriptor area of one of
/// `occurrences`.
fn bad_index(n: i64, occurrences: i64, rule: &str) -> SqlError {
    dynamic_error(
        SqlState::INVALID_DESCRIPTOR_INDEX,
        format!("[ISO/IEC 9075:1992 {rule}] item {n} is not of 1 to {occurrences}, the area's occurrences"),
    )
}

/// [ISO/IEC 9075:1992 §17.4 SR2, SR3; §17.5 SR2, SR3] A value or target of
/// a field shall be of its type in Table 17. This is the error that `what`
/// is not, as `rule` says.
fn wrong_type(rule: &str, what: &str) -> SqlError {
    SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075:1992 {rule}, Table 17] {what}"))
}

/// [ISO/IEC 9075:1992 §17.4 GR2, §17.5 GR5] The error of a DATA value or
/// target whose type `t` does not match the item descriptor area's
/// (SQLSTATE 22005).
fn data_mismatch(rule: &str, t: &DataType) -> SqlError {
    SqlError::new(Code::Data, format!("[ISO/IEC 9075:1992 {rule}, §17.1 SR2] {t} does not match the type the item describes"))
        .with_state(SqlState::ERROR_IN_ASSIGNMENT)
}

/// [ISO/IEC 9075:1992 §17.4 GR7] Assigns each value got to its target, of
/// a type its field's is assigned to \[SR2, SR3, GR2\].
fn got_into(got: Vec<(Value, ParameterSpecification)>, params: &mut Params) -> Result<Completion> {
    for (value, target) in got {
        let rule = "ISO/IEC 9075:1992 §17.4 GR7";
        // [ISO/IEC 9075-2:2023 §20.4 GR4] In a PTF component procedure, a
        // target is its SQL parameter or variable.
        if target.kind == TargetKind::Routine {
            params.assign_routine((target.qualifier.as_deref(), &target.name), value, rule).or_at(target.at)?;
            continue;
        }
        let assigned = assign(value, &target_type(params, &target)?, rule).or_at(target.at)?;
        params.set(&target.name, assigned);
    }
    Ok(Completion::Success)
}

/// Whether `t` is of the type Table 17 gives field `f`, not DATA, for a
/// target if `target` or else for a value. A name's field is a character
/// string, of at least 128 characters for a target. Any other is exact
/// numeric with scale 0.
fn of_field_type(f: DescriptorItem, t: &DataType, target: bool) -> bool {
    /// [ISO/IEC 9075:1992 §17.1 Table 17] The least length of a field of a
    /// name.
    const NAME_LENGTH: u32 = 128;
    if !is_text(f) {
        return matches!(t, DataType::Exact { scale: 0, .. });
    }
    match t {
        DataType::Character { length, .. } | DataType::Varying { length, .. } => !target || *length >= NAME_LENGTH,
        DataType::Exact { .. }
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
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Distinct(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => false,
    }
}

/// What a descriptor statement reads its operands with. `value` gives the
/// value of a `<simple value specification>` and its type. `catalog` is the
/// name of the one catalog, which a character string's character set is
/// of.
pub(crate) struct Operands<'a, V: Fn(&ValueSpecification, &Params) -> Result<(Value, DataType)>> {
    /// The value of a `<simple value specification>`, and its type.
    pub(crate) value: V,
    /// The name of the one catalog.
    pub(crate) catalog: &'a str,
}

impl<V: Fn(&ValueSpecification, &Params) -> Result<(Value, DataType)>> Operands<'_, V> {
    /// The value of `v`, exact with scale 0 as `rule` says it is, as an
    /// `i64`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is not exact with scale 0. SQLSTATE 22003 if it
    /// is past the range of a field (`field_whole`).
    pub(crate) fn whole(&self, v: &ValueSpecification, params: &Params, rule: &str) -> Result<i64> {
        match (self.value)(v, params)? {
            (Value::Exact(d), DataType::Exact { scale: 0, .. }) => field_whole(d.units),
            (_, _) => Err(SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075:1992 {rule}] the value is exact numeric with scale 0"))),
        }
    }
}

impl Session {
    /// The name of the SQL descriptor area `name` names, as `rule` checks
    /// it. It is of no `<PTF descriptor name>`, as no PTF component
    /// procedure runs here.
    pub(super) fn descriptor_name(&self, name: &ExtendedName, params: &Params, rule: &str) -> Result<Name> {
        if name.scope == Scope::Ptf {
            return Err(super::no_ptf_area(name));
        }
        self.extended(name, params, (SqlState::INVALID_DESCRIPTOR_NAME, rule))
    }

    /// What its descriptor statements read their operands with.
    fn operands<'a>(&'a self, catalog: &'a str) -> Operands<'a, impl Fn(&ValueSpecification, &Params) -> Result<(Value, DataType)> + 'a> {
        Operands { value: move |v: &ValueSpecification, params: &Params| value_of(self, v, params), catalog }
    }

    /// The SQL descriptor area `name` names, allocated, as `rule` says.
    pub(super) fn descriptor(&self, name: &ExtendedName, params: &Params, rule: &str) -> Result<(Name, Descriptor)> {
        let key = self.descriptor_name(name, params, rule)?;
        let found = self.inner.borrow().dynamic.descriptors.get(&key).cloned();
        let area = found.ok_or_else(|| not_allocated(&key, rule))?;
        Ok((key, area))
    }

    /// Makes the SQL descriptor area named `key` be `area`.
    pub(super) fn put_descriptor(&self, key: Name, area: Descriptor) {
        self.inner.borrow_mut().dynamic.descriptors.insert(key, area);
    }

    /// [ISO/IEC 9075:1992 §17.2] ALLOCATE DESCRIPTOR. It allocates an SQL
    /// descriptor area of `max` item descriptor areas, or
    /// `DEFAULT_OCCURRENCES` \[SR2\], each undefined \[GR2\].
    ///
    /// # Errors
    ///
    /// SQLSTATE 33000 if the name is no `<identifier>` \[GR1\] or one
    /// allocated \[GR2\]. SQLSTATE 07009 if `max` is less than 1 or more
    /// than `MAX_OCCURRENCES` \[GR3\]. SQLCODE -900 if the session has
    /// `MAX_DESCRIPTORS` already.
    pub(super) fn allocate_descriptor(&self, name: &ExtendedName, max: Option<&ValueSpecification>, params: &Params) -> Result<Completion> {
        let key = self.descriptor_name(name, params, "§17.2 GR1")?;
        let occurrences = max.map_or(Ok(DEFAULT_OCCURRENCES), |v| whole(self, v, params, "§17.2 SR1").map_err(past_index))?;
        let held = self.inner.borrow().dynamic.descriptors.len();
        if self.inner.borrow().dynamic.descriptors.contains_key(&key) {
            return Err(dynamic_error(
                SqlState::INVALID_DESCRIPTOR_NAME,
                format!("[ISO/IEC 9075:1992 §17.2 GR2] SQL descriptor area '{key}' is allocated already"),
            ));
        }
        if !(1..=MAX_OCCURRENCES).contains(&occurrences) {
            let msg = format!("[ISO/IEC 9075:1992 §17.2 GR3] {occurrences} occurrences: an area has 1 to {MAX_OCCURRENCES}");
            return Err(dynamic_error(SqlState::INVALID_DESCRIPTOR_INDEX, msg));
        }
        if held >= MAX_DESCRIPTORS {
            let msg = format!(
                "[DESIGN] a session has at most {MAX_DESCRIPTORS} SQL descriptor areas at one time [ISO/IEC 9075:1992 §17.2 GR3] (RULES.md D18)"
            );
            return Err(SqlError::new(Code::Unsupported, msg));
        }
        self.put_descriptor(key, Descriptor::new(occurrences));
        Ok(Completion::Success)
    }

    /// [ISO/IEC 9075:1992 §17.3] DEALLOCATE DESCRIPTOR.
    ///
    /// # Errors
    ///
    /// SQLSTATE 33000 if no area of the name is allocated \[GR1\].
    pub(super) fn deallocate_descriptor(&self, name: &ExtendedName, params: &Params) -> Result<Completion> {
        let (key, _) = self.descriptor(name, params, "§17.3 GR1")?;
        self.inner.borrow_mut().dynamic.descriptors.remove(&key);
        Ok(Completion::Success)
    }

    /// [ISO/IEC 9075:1992 §17.4] GET DESCRIPTOR. COUNT, or fields of an
    /// item descriptor area, are assigned to their targets \[GR7\].
    ///
    /// # Errors
    ///
    /// SQLSTATE 33000 if no area of the name is allocated \[GR1\]. Otherwise
    /// as `get_from`.
    pub(super) fn get_descriptor(&self, name: &ExtendedName, info: &GetDescriptor, params: &mut Params) -> Result<Completion> {
        let (_, area) = self.descriptor(name, params, "§17.4 GR1")?;
        let catalog = self.catalog_now()?;
        get_from(&area, info, params, &self.operands(&catalog))
    }

    /// [ISO/IEC 9075:1992 §17.5] SET DESCRIPTOR. It sets COUNT, or fields of
    /// an item descriptor area in the order GR4 gives, each as GR5 says.
    ///
    /// # Errors
    ///
    /// SQLSTATE 33000 if no area of the name is allocated \[GR1\]. Otherwise
    /// as `set_into`.
    pub(super) fn set_descriptor(&self, name: &ExtendedName, info: &SetDescriptor, params: &Params) -> Result<Completion> {
        let (key, mut area) = self.descriptor(name, params, "§17.5 GR1")?;
        let catalog = self.catalog_now()?;
        set_into(&mut area, info, params, &self.operands(&catalog))?;
        self.put_descriptor(key, area);
        Ok(Completion::Success)
    }

    /// [ISO/IEC 9075:1992 §17.9 GR2-GR4] Describes the SQL descriptor area
    /// `name` names as `items`. COUNT is their number, and KEY_TYPE is
    /// `key_type` [ISO/IEC 9075-2:2023 §20.10 GR6d]. They are its first item
    /// descriptor areas, unless it has fewer occurrences. Then the warning
    /// is insufficient item descriptor areas (01005).
    ///
    /// # Errors
    ///
    /// SQLSTATE 33000 if no area of the name is allocated \[GR2\].
    pub(super) fn describe_into(&self, name: &ExtendedName, params: &Params, (items, key_type): (Vec<Item>, i64)) -> Result<Completion> {
        let (key, mut area) = self.descriptor(name, params, "§17.9 GR2")?;
        let top = items.iter().filter(|i| i.level() == 0).count();
        let insufficient = area.describe(items, (top, key_type));
        self.put_descriptor(key, area);
        Ok(if insufficient { Completion::Warning(SqlState::INSUFFICIENT_ITEM_DESCRIPTOR_AREAS) } else { Completion::Success })
    }

    /// The name of the one catalog, as the definitions now give it.
    pub(super) fn catalog_now(&self) -> Result<String> {
        Ok(self.db.snapshot()?.catalog_name())
    }
}

/// [ISO/IEC 9075:1992 §17.4; ISO/IEC 9075-2:2023 §20.4] GET DESCRIPTOR
/// `info` of `area`, its operands read by `read`. COUNT, or fields of an
/// item descriptor area, are assigned to their targets in `params`
/// \[GR7\].
///
/// # Errors
///
/// SQLCODE -103 if a target is not of its field's type \[SR2, SR3\].
/// SQLSTATE 22005 if DATA's is not the item's \[GR2\]. SQLSTATE 07009 if
/// the item number is not of the area's occurrences \[GR3\]. SQLSTATE 22002
/// if DATA is got of a negative INDICATOR and INDICATOR is not got
/// \[GR5\]. SQLSTATE 0700C for DATA of a row or an array's element. Those
/// of assignment.
pub(crate) fn get_from<V: Fn(&ValueSpecification, &Params) -> Result<(Value, DataType)>>(
    area: &Descriptor,
    info: &GetDescriptor,
    params: &mut Params,
    read: &Operands<'_, V>,
) -> Result<Completion> {
    let (number, items) = match info {
        GetDescriptor::Header(header) => return got_header(area, header, params),
        GetDescriptor::Value { number, items } => (read.whole(number, params, "§17.4 SR1").map_err(past_index)?, items),
    };
    if !(1..=area.occurrences).contains(&number) {
        return Err(bad_index(number, area.occurrences, "§17.4 GR3"));
    }
    if number > area.count {
        // [§17.4 GR4] An item beyond COUNT is no data.
        return Ok(Completion::NoData);
    }
    let item = area.item(number);
    let mut got: Vec<(Value, ParameterSpecification)> = Vec::new();
    let indicator = items.iter().any(|(_, f)| *f == DescriptorItem::Indicator);
    for (target, f) in items {
        let t = target_type(params, target)?;
        if *f != DescriptorItem::Data {
            if !of_field_type(*f, &t, true) {
                return Err(wrong_type("§17.4 SR3", &format!("the target of {} is not of its type", f.name())));
            }
            got.push((item.get(*f), target.clone()));
            continue;
        }
        if let Some(value) = got_data(area, (number, &item), (&t, indicator), read.catalog)? {
            got.push((value, target.clone()));
        }
    }
    got_into(got, params)
}

/// [ISO/IEC 9075:1992 §17.4 GR2, GR5, GR7d] The DATA of item `number`,
/// `item`, of `area` got into a target of type `t`. `indicator` is whether
/// INDICATOR is got with it. None if INDICATOR is negative, and then its
/// target is left as it is.
fn got_data(area: &Descriptor, (number, item): (i64, &Item), (t, indicator): (&DataType, bool), catalog: &str) -> Result<Option<Value>> {
    let represented = area.represented(number, area.occurrences, catalog);
    if !represented.is_some_and(|(described, _)| matches(&described, t, true)) {
        return Err(data_mismatch("§17.4 GR2", t));
    }
    // [ISO/IEC 9075-2:2023 §20.4 GR5a, GR5b] An array's element and a row
    // have no DATA.
    if area.under_collection(number) || item.code() == code::ROW {
        let msg = format!("[ISO/IEC 9075-2:2023 §20.4 GR5a, GR5b] item {number} has no DATA: it is a row, or an array's element");
        return Err(dynamic_error(SqlState::UNDEFINED_DATA_VALUE, msg));
    }
    let negative = item.number(DescriptorItem::Indicator) < 0;
    if negative && !indicator {
        let msg = "[ISO/IEC 9075:1992 §17.4 GR5] INDICATOR is negative, and DATA is got without it";
        return Err(SqlError::new(Code::Data, msg).with_state(SqlState::NULL_VALUE_NO_INDICATOR));
    }
    Ok((!negative).then(|| item.get(DescriptorItem::Data)))
}

/// [ISO/IEC 9075:1992 §17.5; ISO/IEC 9075-2:2023 §20.5] SET DESCRIPTOR
/// `info` of `area`, its operands read by `read`. It sets COUNT, or fields
/// of an item descriptor area in the order GR4 gives, each as GR5 says.
///
/// # Errors
///
/// SQLCODE -103 if a value is not of its field's type \[SR2, SR3\].
/// SQLSTATE 07009 if the item number is not of the area's occurrences
/// \[GR2\]. SQLSTATE 22005 if DATA's type does not match the item's
/// \[GR5\]. SQLSTATE 0700D for DATA of a row or an array's element. As
/// `Descriptor::level_may_be` for LEVEL.
pub(crate) fn set_into<V: Fn(&ValueSpecification, &Params) -> Result<(Value, DataType)>>(
    area: &mut Descriptor,
    info: &SetDescriptor,
    params: &Params,
    read: &Operands<'_, V>,
) -> Result<()> {
    let (number, items) = match info {
        SetDescriptor::Count(v) => {
            area.count = read.whole(v, params, "§17.5 SR2")?;
            return Ok(());
        }
        SetDescriptor::Value { number, items } => (read.whole(number, params, "§17.5 SR1").map_err(past_index)?, items),
    };
    if !(1..=area.occurrences).contains(&number) {
        return Err(bad_index(number, area.occurrences, "§17.5 GR2"));
    }
    // The item is copied out once, its fields set in order, and put back
    // before DATA, the last, is set against them.
    let mut item = area.item(number);
    let mut changed = false;
    for f in SET_ORDER {
        let Some((_, v)) = items.iter().find(|(set, _)| *set == f) else { continue };
        let (value, t) = (read.value)(v, params)?;
        if f == DescriptorItem::Data {
            if changed {
                area.items.insert(number, std::mem::take(&mut item));
            }
            return set_data(area, number, (value, &t), read.catalog);
        }
        if !of_field_type(f, &t, false) {
            return Err(wrong_type("§17.5 SR3", &format!("the value of {} is not of its type", f.name())));
        }
        // A numeric field holds what an `i64` does, so it is read back exact.
        let held = if let Value::Exact(d) = &value { Some(field_whole(d.units)?) } else { None };
        if f == DescriptorItem::Level {
            let Some(level) = held else { return Err(wrong_type("§17.5 SR3", "the value of LEVEL is not of its type")) };
            area.level_may_be(number, level)?;
        }
        set_field(&mut item, f, value, read.catalog);
        changed = true;
    }
    if changed {
        area.items.insert(number, item);
    }
    Ok(())
}

/// [ISO/IEC 9075:1992 §17.5 GR5; ISO/IEC 9075-2:2023 §20.5 GR4a] Sets DATA
/// of item `number` of `area` to `value`, of type `t`, if its type matches
/// the one the item represents, of the catalog `catalog`.
///
/// # Errors
///
/// SQLSTATE 0700D if the item is a row or an array's element \[GR4a i,
/// ii\]. SQLSTATE 22005 if the type does not match \[GR4a iii\].
fn set_data(area: &mut Descriptor, number: i64, (value, t): (Value, &DataType), catalog: &str) -> Result<()> {
    let mut item = area.item(number);
    if area.under_collection(number) || item.code() == code::ROW {
        let msg = format!("[ISO/IEC 9075-2:2023 §20.5 GR4a i, ii] item {number} has no DATA: it is a row, or an array's element");
        return Err(dynamic_error(SqlState::INVALID_DATA_TARGET, msg));
    }
    if !area.represented(number, area.occurrences, catalog).is_some_and(|(described, _)| matches(&described, t, false)) {
        return Err(data_mismatch("§17.5 GR5", t));
    }
    item.set(DescriptorItem::Data, value);
    area.items.insert(number, item);
    Ok(())
}

/// [ISO/IEC 9075:1992 §17.5 GR4, GR5] Sets field `f`, not DATA, of `item`
/// to `value`. Then it sets the fields GR5 sets with it, and makes DATA
/// undefined \[GR4\].
fn set_field(item: &mut Item, f: DescriptorItem, value: Value, catalog: &str) {
    item.set(f, value);
    item.forget(DescriptorItem::Data);
    if f == DescriptorItem::Type {
        set_type(item, catalog);
    } else if f == DescriptorItem::DatetimeIntervalCode {
        set_interval_code(item);
    }
}

/// [ISO/IEC 9075:1992 §17.5 GR5a-h; ISO/IEC 9075-2:2023 §20.5 GR4c] TYPE
/// set. The fields its type takes are set as GR5 says. Every other but
/// LEVEL and NAME is made undefined.
fn set_type(item: &mut Item, catalog: &str) {
    // [§20.5 GR4c ii] The others' values are implementation-dependent
    // (UV113). NAME, which GR3 sets just before, keeps its own.
    item.keep_only(&[DescriptorItem::Type, DescriptorItem::Level, DescriptorItem::Name]);
    match item.number(DescriptorItem::Type) {
        // [ISO/IEC 9075-2:2023 §20.5 GR4c iii 1] In a PTF descriptor area
        // the collation is the default one of SQL_TEXT. In another it is
        // implementation-dependent (UV113), so it is the same.
        code::CHARACTER | code::VARYING | code::CLOB => {
            item.default_character_set(catalog);
            item.default_collation(catalog);
            item.set_number(DescriptorItem::Length, 1);
        }
        // [ISO/IEC 9075-2:2023 §20.5 GR4c iii 2 to 4] A binary string or a
        // large object locator takes LENGTH 1.
        code::BINARY | code::BINARY_VARYING | code::BLOB | code::CLOB_LOCATOR | code::BLOB_LOCATOR => {
            item.set_number(DescriptorItem::Length, 1);
        }
        code::DATETIME => item.set_number(DescriptorItem::Precision, 0),
        code::INTERVAL => item.set_number(DescriptorItem::DatetimeIntervalPrecision, LEADING_PRECISION),
        code::NUMERIC | code::DECIMAL => {
            item.set_number(DescriptorItem::Scale, 0);
            item.set_number(DescriptorItem::Precision, i64::from(DEFAULT_EXACT_PRECISION));
        }
        // [§17.5 GR5g] FLOAT's precision when it is written without one.
        code::FLOAT => item.set_number(DescriptorItem::Precision, i64::from(DOUBLE_PRECISION)),
        // [ISO/IEC 9075-2:2023 §20.5 GR4c iii 8] DECFLOAT's when written
        // without one (IA235).
        code::DECFLOAT => item.set_number(DescriptorItem::Precision, i64::from(DEFAULT_DECFLOAT_PRECISION)),
        _ => {}
    }
}

/// [ISO/IEC 9075:1992 §17.5 GR5i, GR5j] DATETIME_INTERVAL_CODE set. A
/// datetime takes PRECISION 0, or 6 for a TIMESTAMP. An interval takes
/// DATETIME_INTERVAL_PRECISION 2, and PRECISION 6 if it ends in SECOND or
/// else 0. DATA is left undefined by `set_field`.
fn set_interval_code(item: &mut Item) {
    let dic = item.number(DescriptorItem::DatetimeIntervalCode);
    match item.number(DescriptorItem::Type) {
        code::DATETIME => item.set_number(DescriptorItem::Precision, if TIMESTAMPS.contains(&dic) { TIMESTAMP_PRECISION } else { 0 }),
        code::INTERVAL => {
            item.set_number(DescriptorItem::DatetimeIntervalPrecision, LEADING_PRECISION);
            item.set_number(DescriptorItem::Precision, if TO_SECOND.contains(&dic) { SECOND_PRECISION } else { 0 });
        }
        _ => {}
    }
}

/// GET DESCRIPTOR's `header` items [ISO/IEC 9075:1992 §17.4] of `area`,
/// got into their targets.
///
/// # Errors
///
/// SQLCODE -103 if a target is not exact numeric of scale 0 \[SR2\].
/// Those of assignment.
fn got_header(area: &Descriptor, header: &[(ParameterSpecification, HeaderItem)], params: &mut Params) -> Result<Completion> {
    let mut got = Vec::with_capacity(header.len());
    for (target, h) in header {
        if !of_field_type(DescriptorItem::Type, &target_type(params, target)?, true) {
            return Err(wrong_type("§17.4 SR2", "the target of COUNT, TOP_LEVEL_COUNT or KEY_TYPE is exact numeric with scale 0"));
        }
        let n = match h {
            HeaderItem::Count => area.count,
            HeaderItem::TopLevelCount => area.top_level,
            HeaderItem::KeyType => area.key_type,
        };
        got.push((exact(n), target.clone()));
    }
    got_into(got, params)
}
