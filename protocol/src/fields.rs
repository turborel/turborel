//! The fields messages are made of. They are values, data types, columns,
//! rows, parameters and failures, each written and read as the crate's
//! format says.

use turborel::bytes::{Put, Reader};
use turborel::error::Result;
use turborel::params::ParameterType;
use turborel::storage::Row;
use turborel::value::datetime::Moment;
use turborel::value::lob::{Lob, LobKind};
use turborel::value::types::{ExtensionType, Field, TypeParams, uuid};
use turborel::value::xml::XmlValue;
use turborel::value::{DataType, SqlType, Value, types};

use crate::{Column, Failure};

pub(crate) const NULL: u8 = 0;
pub(crate) const CHARACTER: u8 = 1;
pub(crate) const EXACT: u8 = 2;
const APPROXIMATE: u8 = 3;
/// A type or value beyond the standard, a plug-in's (RULES.md D53).
const EXTENSION: u8 = 4;
/// CHARACTER VARYING, as a type. Its values are strings, as CHARACTER's.
const VARYING: u8 = 5;
/// BINARY, as a type, and a binary string of either binary type, as a value.
const BINARY: u8 = 6;
/// BINARY VARYING, as a type. Its values are binary strings, as BINARY's.
const BINARY_VARYING: u8 = 7;
/// DATE, as a type and a value.
const DATE: u8 = 8;
/// TIME, as a type, and a time of either time type, as a value.
const TIME: u8 = 9;
/// TIME WITH TIME ZONE, as a type.
const TIME_ZONED: u8 = 10;
/// TIMESTAMP, as a type, and a timestamp of either type, as a value.
const TIMESTAMP: u8 = 11;
/// TIMESTAMP WITH TIME ZONE, as a type.
const TIMESTAMP_ZONED: u8 = 12;
/// INTERVAL, as a type and a value. Its qualifier says its class.
const INTERVAL: u8 = 13;
/// BOOLEAN, as a type and a value.
const BOOLEAN: u8 = 14;
/// DECFLOAT, as a type and a value.
const DECFLOAT: u8 = 15;
/// An array type, its maximum cardinality and then its element type. An
/// array value is its elements' count and then each element's value.
const ARRAY: u8 = 16;
/// A row type, its degree and then each field's name and type. A row value
/// is its fields' count and then each field's value.
const ROW: u8 = 17;
/// CHARACTER LARGE OBJECT, as a type. No value has this tag, nor
/// `BLOB`'s, as a large object's value goes by `LOB_INLINE` or
/// `LOB_LOCATOR` (RULES.md D3531).
const CLOB: u8 = 18;
/// BINARY LARGE OBJECT, as a type.
const BLOB: u8 = 19;
/// A large object's value held whole in the message. It is its kind (0
/// character, 1 binary), then its octets after their count
/// (`SERVER.LOB_INLINE_BYTES`).
const LOB_INLINE: u8 = 20;
/// A large object's value by its locator [ISO/IEC 9075-2:2023 §4.37.5].
/// It is its kind, the locator u32, its octets u64 and its characters u64.
/// The client reads it by Lob messages (`lobs.rs`).
const LOB_LOCATOR: u8 = 21;
/// A multiset type, then its element type. A multiset value is its
/// elements' count and then each element's value, in an order
/// implementation-dependent [ISO/IEC 9075-2:2023 §4.12.3] (RULES.md D80).
const MULTISET: u8 = 22;
/// [ISO/IEC 9075-2:2023 §4.9.3] A structured type, then its name and its
/// proper supertypes' names, their count first. A value of one is its most
/// specific type's schema and name, then its attributes as a row's values
/// (RULES.md D81).
const STRUCTURED: u8 = 23;
/// [ISO/IEC 9075-2:2023 §4.11] A reference type, then its referenced type
/// as a structured type's names and its scope. A reference is its octets.
const REFERENCE: u8 = 24;
/// [ISO/IEC 9075-2:2023 §4.8] The JSON type. A value of it is its stored
/// form, its count first, which a client shows as its JSON text.
const JSON: u8 = 25;
/// [ISO/IEC 9075-14:2006 draft §4.2] An XML type, then its primary and
/// secondary modifiers. An XML value is its serialization as CONTENT, a
/// string, which a client parses as CONTENT when it needs its nodes
/// (RULES.md D106).
const XML: u8 = 26;
/// \[EXTENSION\] UUID, as a type, with no parameters. A UUID value is its
/// 16 octets as its kind writes them, so a client reads it as a UUID with no
/// type registry (RULES.md D184).
const UUID: u8 = 27;

pub(crate) fn put_count(b: &mut Vec<u8>, n: usize) {
    b.put_u32(u32::try_from(n).unwrap_or(u32::MAX));
}

/// `count` items read by `item`, after their count.
pub(crate) fn counted<T>(r: &mut Reader<'_>, item: fn(&mut Reader<'_>) -> Result<T>) -> Result<Vec<T>> {
    let count = r.u32()?;
    // Nothing is reserved for `count`. What is held grows only with items
    // read, so a false count cannot make the reader hold more than it was sent.
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(item(r)?);
    }
    Ok(items)
}

pub(crate) fn put_flag(b: &mut Vec<u8>, set: bool) {
    b.put_u8(u8::from(set));
}

pub(crate) fn flag(r: &mut Reader<'_>) -> Result<bool> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(r.corrupt("a flag is neither 0 nor 1")),
    }
}

pub(crate) fn put_strs(b: &mut Vec<u8>, strs: &[String]) {
    put_count(b, strs.len());
    for s in strs {
        b.put_str(s);
    }
}

pub(crate) fn strs(r: &mut Reader<'_>) -> Result<Vec<String>> {
    counted(r, string)
}

fn string(r: &mut Reader<'_>) -> Result<String> {
    r.str()
}

/// Writes a type, its kind's tag and then its parameters, as its kind
/// writes them. Of a kind beyond the standard it writes its name and its
/// parameters, which a client reads without the kind. A distinct type goes as its
/// source type, as its from-sql transform gives its values to a host
/// [ISO/IEC 9075-2:2023 §4.9.6, §11.51 GR2b] (RULES.md D69).
fn put_type(b: &mut Vec<u8>, t: &DataType) {
    match t {
        DataType::Character { .. } => b.put_u8(CHARACTER),
        DataType::Varying { .. } => b.put_u8(VARYING),
        DataType::Binary { .. } => b.put_u8(BINARY),
        DataType::VarBinary { .. } => b.put_u8(BINARY_VARYING),
        DataType::Boolean => b.put_u8(BOOLEAN),
        DataType::Date => b.put_u8(DATE),
        DataType::Time { zoned: false, .. } => b.put_u8(TIME),
        DataType::Time { zoned: true, .. } => b.put_u8(TIME_ZONED),
        DataType::Timestamp { zoned: false, .. } => b.put_u8(TIMESTAMP),
        DataType::Timestamp { zoned: true, .. } => b.put_u8(TIMESTAMP_ZONED),
        DataType::Interval(_) => b.put_u8(INTERVAL),
        DataType::Exact { .. } => b.put_u8(EXACT),
        DataType::Approximate { .. } => b.put_u8(APPROXIMATE),
        DataType::DecFloat { .. } => b.put_u8(DECFLOAT),
        DataType::Lob { kind: LobKind::Character, .. } => b.put_u8(CLOB),
        DataType::Lob { kind: LobKind::Binary, .. } => b.put_u8(BLOB),
        DataType::Array(a) => {
            b.put_u8(ARRAY);
            b.put_u32(a.max);
            put_type(b, &a.element);
            return;
        }
        DataType::Multiset(m) => {
            b.put_u8(MULTISET);
            put_type(b, &m.element);
            return;
        }
        DataType::Row(row) => return put_row_type(b, row),
        DataType::Distinct(d) => return put_type(b, &d.source),
        DataType::Structured(_) => b.put_u8(STRUCTURED),
        DataType::Reference(_) => b.put_u8(REFERENCE),
        DataType::Json => b.put_u8(JSON),
        DataType::Xml(_) => b.put_u8(XML),
        DataType::Extension(e) => return put_extension_type(b, e),
    }
    t.kind().put_params(t, b);
}

/// Writes a row type, its tag, then its fields' count, and each field's
/// name and type.
fn put_row_type(b: &mut Vec<u8>, row: &types::RowType) {
    b.put_u8(ROW);
    put_count(b, row.fields.len());
    for f in &row.fields {
        b.put_str(&f.name);
        put_type(b, &f.data_type);
    }
}

/// Writes a type beyond the standard, its tag, its kind's name, then its
/// parameters' count and each parameter.
fn put_extension_type(b: &mut Vec<u8>, e: &ExtensionType) {
    if e.kind.name() == uuid::UUID_NAME {
        return b.put_u8(UUID);
    }
    b.put_u8(EXTENSION);
    b.put_str(e.kind.name());
    put_count(b, e.params.values().len());
    for p in e.params.values() {
        b.put_u32(*p);
    }
}

/// A parameter of a type beyond the standard.
fn param(r: &mut Reader<'_>) -> Result<u32> {
    r.u32()
}

/// The kind of type or value of `tag`, one of the standard's.
fn kind_of(tag: u8) -> Option<&'static dyn SqlType> {
    match tag {
        CHARACTER => Some(&types::CHARACTER),
        EXACT => Some(&types::EXACT),
        APPROXIMATE => Some(&types::APPROXIMATE),
        DECFLOAT => Some(&types::DECFLOAT),
        VARYING => Some(&types::VARYING),
        BINARY => Some(&types::BINARY),
        BINARY_VARYING => Some(&types::BINARY_VARYING),
        BOOLEAN => Some(&types::BOOLEAN),
        DATE => Some(&types::DATE),
        TIME => Some(&types::TIME),
        TIME_ZONED => Some(&types::TIME_ZONED),
        TIMESTAMP => Some(&types::TIMESTAMP),
        TIMESTAMP_ZONED => Some(&types::TIMESTAMP_ZONED),
        INTERVAL => Some(&types::INTERVAL_DAY_TIME),
        CLOB => Some(&types::CLOB),
        BLOB => Some(&types::BLOB),
        STRUCTURED => Some(&types::STRUCTURED),
        REFERENCE => Some(&types::REFERENCE),
        JSON => Some(&types::JSON),
        XML => Some(&types::XML),
        UUID => Some(&uuid::UUID_TYPE),
        _ => None,
    }
}

fn data_type(r: &mut Reader<'_>) -> Result<DataType> {
    let tag = r.u8()?;
    match tag {
        ARRAY => return r.nested(array_type),
        MULTISET => return r.nested(|r| Ok(DataType::multiset(data_type(r)?))),
        ROW => return r.nested(row_type),
        _ => {}
    }
    if tag == EXTENSION {
        let name = r.str()?;
        let params = counted(r, param)?;
        let params = TypeParams::of(&params).ok_or_else(|| r.corrupt("a type has too many parameters"))?;
        // A kind not registered where it is read, as at a client, has its
        // values shown as their text (`types::Unregistered`).
        let kind = r.types().and_then(|t| t.kind(&name)).unwrap_or(&types::UNREGISTERED_KIND);
        return Ok(DataType::Extension(ExtensionType { kind, params }));
    }
    kind_of(tag).ok_or_else(|| r.corrupt("no data type has this tag"))?.params(r)
}

/// An array type's maximum cardinality and element type.
fn array_type(r: &mut Reader<'_>) -> Result<DataType> {
    let max = r.u32()?;
    if !(1..=types::MAX_ARRAY_CARDINALITY).contains(&max) {
        return Err(r.corrupt("an array type's maximum cardinality is out of range"));
    }
    Ok(DataType::array(data_type(r)?, max))
}

/// A row type's fields, one or more.
fn row_type(r: &mut Reader<'_>) -> Result<DataType> {
    let fields = counted(r, field)?;
    if fields.is_empty() {
        return Err(r.corrupt("a row type has no fields"));
    }
    Ok(DataType::row(fields))
}

/// A field's name and type.
fn field(r: &mut Reader<'_>) -> Result<Field> {
    Ok(Field { name: r.str()?, data_type: data_type(r)?, unnamed: false })
}

pub(crate) fn put_column(b: &mut Vec<u8>, c: &Column) {
    put_flag(b, c.name.is_some());
    if let Some(name) = &c.name {
        b.put_str(name);
    }
    put_type(b, &c.data_type);
    put_flag(b, c.not_null);
}

pub(crate) fn column(r: &mut Reader<'_>) -> Result<Column> {
    let name = if flag(r)? { Some(r.str()?) } else { None };
    Ok(Column { name, data_type: data_type(r)?, not_null: flag(r)?, declared: None })
}

/// [ISO/IEC 9075:1992 §17.9 GR4] Writes a dynamic parameter's type.
/// CHARACTER VARYING of the longest length is flagged.
pub(crate) fn put_parameter(b: &mut Vec<u8>, p: &ParameterType) {
    put_flag(b, *p == ParameterType::Varying);
    put_type(b, &p.clone().data_type());
}

pub(crate) fn parameter(r: &mut Reader<'_>) -> Result<ParameterType> {
    let varying = flag(r)?;
    let t = data_type(r)?;
    Ok(if varying { ParameterType::Varying } else { ParameterType::Of(t) })
}

/// Writes a value, its kind's tag and then its bytes, as its kind writes
/// them. Of a kind beyond the standard it writes its kind's name, the
/// value as text and its kind's bytes, so a client without the kind still
/// shows it.
pub(crate) fn put_value(b: &mut Vec<u8>, v: &Value) {
    let tag = match v {
        Value::Null => NULL,
        Value::Char(_) => CHARACTER,
        Value::Exact(_) => EXACT,
        Value::Approx(_) => APPROXIMATE,
        Value::DecFloat(_) => DECFLOAT,
        Value::Binary(_) => BINARY,
        Value::Bool(_) => BOOLEAN,
        Value::Datetime(d) => match d.moment {
            Moment::Date => DATE,
            Moment::Time => TIME,
            Moment::Timestamp => TIMESTAMP,
        },
        Value::Interval(_) => INTERVAL,
        Value::Reference(_) => REFERENCE,
        Value::Json(_) => JSON,
        Value::Lob(l) => return put_lob(b, l),
        Value::Structured(st) => {
            b.put_u8(STRUCTURED);
            b.put_str(&st.of.schema);
            b.put_str(&st.of.name);
            put_row(b, &st.attributes);
            return;
        }
        Value::Array(parts) | Value::Multiset(parts) | Value::Row(parts) => {
            let tag = if matches!(v, Value::Array(_)) {
                ARRAY
            } else if matches!(v, Value::Multiset(_)) {
                MULTISET
            } else {
                ROW
            };
            b.put_u8(tag);
            put_row(b, parts);
            return;
        }
        Value::Extension(e) => return put_extension_value(b, (v, e)),
        // A server serializes it as it places a row (`server/native/lobs.rs`),
        // so one with no serialization is refused there, before it is sent.
        Value::Xml(x) => {
            b.put_u8(XML);
            b.put_str(&x.text().unwrap_or_default());
            return;
        }
    };
    b.put_u8(tag);
    if let Some(kind) = v.kind() {
        kind.put_value(v, b);
    }
}

/// Writes a value of a type beyond the standard, `v` of the extension
/// value `e`. It writes its tag, its kind's name, the value as text and its
/// kind's bytes. One received unregistered goes back as it came. A UUID
/// goes under its own tag.
fn put_extension_value(b: &mut Vec<u8>, (v, e): (&Value, &types::ExtensionValue)) {
    if e.kind.name() == uuid::UUID_NAME {
        b.put_u8(UUID);
        return e.kind.put_value(v, b);
    }
    b.put_u8(EXTENSION);
    let (name, text, bytes) = types::parts(v).filter(|_| e.kind.name() == types::UNREGISTERED.name()).unwrap_or_else(|| {
        let mut bytes = Vec::new();
        e.kind.put_value(v, &mut bytes);
        (e.kind.name().to_owned(), e.kind.text(v), bytes)
    });
    b.put_str(&name);
    b.put_str(&text);
    b.put_bytes(&bytes);
}

pub(crate) fn value(r: &mut Reader<'_>) -> Result<Value> {
    match r.u8()? {
        NULL => Ok(Value::Null),
        EXTENSION => {
            let (name, text, bytes) = (r.str()?, r.str()?, r.bytes()?);
            match r.types().and_then(|t| t.get(&name)) {
                Some(kind) => kind.value(&mut Reader::received(bytes, "a value")),
                None => Ok(types::unregistered(&name, &text, bytes)),
            }
        }
        LOB_INLINE => {
            let kind = lob_kind(r)?;
            let bytes = r.bytes()?;
            match kind {
                LobKind::Character => std::str::from_utf8(bytes).map(|s| Value::Lob(Lob::of_text(s))).map_err(|_| r.corrupt("not UTF-8")),
                LobKind::Binary => Ok(Value::Lob(Lob::of_octets(bytes))),
            }
        }
        LOB_LOCATOR => {
            let kind = lob_kind(r)?;
            let (locator, octets, chars) = (r.u32()?, r.u64()?, r.u64()?);
            Ok(Value::Lob(Lob::of_locator(kind, locator, (octets, chars))))
        }
        ARRAY => r.nested(|r| Ok(Value::Array(counted(r, value)?.into()))),
        MULTISET => r.nested(|r| multiset(counted(r, value)?, r)),
        ROW => r.nested(|r| Ok(Value::Row(counted(r, value)?.into()))),
        XML => Ok(Value::Xml(XmlValue::serialized(&r.str()?))),
        STRUCTURED => r.nested(|r| {
            let of = types::UdtName { schema: r.str()?, name: r.str()? };
            Ok(Value::Structured(std::sync::Arc::new(types::Structured::new(std::sync::Arc::new(of), counted(r, value)?.into()))))
        }),
        // [DESIGN] RULES.md D3531. A type's tag of a large object is no
        // value's, so the stored form its kind reads, which may name a
        // large object a table keeps, is never taken from the wire.
        CLOB | BLOB => Err(r.corrupt("no value has this tag")),
        tag => kind_of(tag).ok_or_else(|| r.corrupt("no value has this tag"))?.value(r),
    }
}

/// A multiset of `elements`, no more than its maximum cardinality
/// (`MAX_MULTISET_CARDINALITY`).
fn multiset(elements: Vec<Value>, r: &Reader<'_>) -> Result<Value> {
    if u32::try_from(elements.len()).is_ok_and(|n| n > types::MAX_MULTISET_CARDINALITY) {
        return Err(r.corrupt("a multiset has more elements than its maximum cardinality"));
    }
    Ok(Value::Multiset(elements.into()))
}

/// Writes a large object. It goes whole if it is held whole, as a server
/// sends one short enough and a client one it made. Else it goes by its
/// locator, as a server sends one it has registered (`server/native/lobs.rs`).
/// One that is neither is never sent. It would go as locator 0, which names
/// none, so reading it fails.
fn put_lob(b: &mut Vec<u8>, l: &Lob) {
    let kind = match l.kind() {
        LobKind::Character => 0,
        LobKind::Binary => 1,
    };
    if let Some(bytes) = l.inline() {
        b.put_u8(LOB_INLINE);
        b.put_u8(kind);
        b.put_bytes(bytes);
        return;
    }
    b.put_u8(LOB_LOCATOR);
    b.put_u8(kind);
    b.put_u32(l.locator().unwrap_or(0));
    b.put_u64(l.octets());
    b.put_u64(l.chars());
}

/// A large object's kind, as `put_lob` writes it.
fn lob_kind(r: &mut Reader<'_>) -> Result<LobKind> {
    match r.u8()? {
        0 => Ok(LobKind::Character),
        1 => Ok(LobKind::Binary),
        _ => Err(r.corrupt("not a kind of large object")),
    }
}

/// The bytes `row` takes in a Rows reply, or as an Execute's values.
pub fn row_size(row: &Row) -> usize {
    let values = row.iter().map(|v| match v {
        Value::Null => 1_usize,
        Value::Char(s) => s.len().saturating_add(5),
        // Its tag, its units or coefficient, and its scale or exponent.
        Value::Exact(_) | Value::DecFloat(_) => 21,
        Value::Approx(_) => 9,
        // Its tag and its byte.
        Value::Bool(_) => 2,
        // Its tag, then its octets after their count.
        Value::Binary(b) => b.bytes().len().saturating_add(5),
        // Its tag and kind, then its octets after their count, or its
        // locator and counts.
        Value::Lob(l) => l.inline().map_or(22, |bytes| bytes.len().saturating_add(6)),
        // Its tag, its zone's flag, precision and displacement, and its
        // instant.
        Value::Datetime(_) => 15,
        // Its tag, its qualifier's four words, and its units.
        Value::Interval(_) => 33,
        // Its tag, then its octets after their count.
        Value::Reference(r) => r.bytes().len().saturating_add(5),
        Value::Json(j) => j.bytes().len().saturating_add(5),
        Value::Array(_) | Value::Multiset(_) | Value::Row(_) | Value::Structured(_) | Value::Extension(_) | Value::Xml(_) => {
            let mut b = Vec::new();
            put_value(&mut b, v);
            b.len()
        }
    });
    values.fold(4, usize::saturating_add)
}

/// Writes a row, or an Execute's values, their count and then each.
pub(crate) fn put_row(b: &mut Vec<u8>, row: &[Value]) {
    put_count(b, row.len());
    for v in row {
        put_value(b, v);
    }
}

pub(crate) fn row(r: &mut Reader<'_>) -> Result<Row> {
    counted(r, value)
}

pub(crate) fn put_failure(b: &mut Vec<u8>, f: &Failure) {
    b.put_u32(f.sqlcode.cast_unsigned());
    b.put_str(&f.sqlstate);
    b.put_str(&f.message);
    put_flag(b, f.rule.is_some());
    if let Some(rule) = &f.rule {
        b.put_str(rule);
    }
    put_flag(b, f.position.is_some());
    if let Some(position) = f.position {
        b.put_u64(position);
    }
    put_flag(b, f.active);
    if let Some(diagnostics) = &f.diagnostics {
        diagnostics.put(b);
    }
}

pub(crate) fn failure(r: &mut Reader<'_>) -> Result<Failure> {
    let sqlcode = r.u32()?.cast_signed();
    let sqlstate = r.str()?;
    let message = r.str()?;
    let rule = if flag(r)? { Some(r.str()?) } else { None };
    let position = if flag(r)? { Some(r.u64()?) } else { None };
    let active = flag(r)?;
    let diagnostics = crate::diagnostics::read_diagnostics(r)?.map(Box::new);
    Ok(Failure { sqlcode, sqlstate, message, rule, position, active, diagnostics })
}
