//! \[DESIGN\] What a data type does (RULES.md D39, D53). One contract,
//! `SqlType`, serves SQL's standard types, which are built in, and the
//! types beyond them, which are plug-ins.
//!
//! A `DataType` names its kind (`DataType::kind`), and every type-level
//! operation goes through it. The kind says how the type is written, what
//! it compares with, and how store assignment and CAST to it work. It gives
//! its value's bytes in the log and on the wire, in a record and in an
//! index key, its literal, and its descriptor in the Information Schema.
//! Values compare and hash by their own kind (`value::compare`,
//! `value::bucket`). A built-in kind's value is a variant of `Value`
//! matched directly, so the hot path makes no virtual call.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use super::{Bucket, DataType, Value};
use crate::bytes::Reader;
use crate::error::{Code, Result, SqlError, SqlState};

mod approximate;
pub(crate) mod array;
mod binary;
mod boolean;
mod character;
pub(crate) mod composite;
pub(crate) use composite::rows_hold;
pub(crate) mod datetime;
mod decfloat;
mod descriptor;
pub(crate) mod distinct;
mod exact;
pub mod family;
mod identity;
pub(crate) mod interval;
mod json;
pub(crate) mod lob;
pub(crate) mod multiset;
pub(crate) mod reference;
mod registry;
mod row;
pub(crate) mod structured;
pub(crate) mod tags;
mod unregistered;
pub mod uuid;
mod varying;
pub(crate) mod xml;

pub use approximate::{APPROXIMATE, Approximate};
pub use array::{ARRAY, ARRAY_NAME, ArrayKind, ArrayType, MAX_ARRAY_CARDINALITY};
pub use binary::{BINARY, BINARY_NAME, BINARY_VARYING, BinaryKind, VARBINARY_NAME};
pub(crate) use boolean::as_text as boolean_text;
pub use boolean::{BOOLEAN, BOOLEAN_NAME, Boolean};
pub use character::{CHARACTER, Character};
pub use datetime::{Chronon, DATE, TIME, TIME_ZONED, TIMESTAMP, TIMESTAMP_ZONED};
pub(crate) use decfloat::arith as decfloat_arith;
pub(crate) use decfloat::compare_decfloat_exact;
pub use decfloat::{DECFLOAT, DECFLOAT_NAME, DecFloatKind};
pub use descriptor::{Descriptor, XmlSchemaNamed};
pub use distinct::{DISTINCT, DistinctKind, DistinctType, USER_DEFINED_NAME};
pub(crate) use exact::narrow_key;
pub use exact::{BIGINT_NAME, EXACT, Exact, narrow_scale, wide_scale, word_holds};
pub use identity::{Builtin, FamilyIdentity, Identity};
pub use interval::{INTERVAL_DAY_TIME, INTERVAL_YEAR_MONTH, IntervalKind};
pub use json::{JSON, JSON_NAME, JsonKind};
pub use lob::{BLOB, BLOB_NAME, CLOB, CLOB_NAME, LARGE_NAME, LobType, NCLOB_NAME, OBJECT_NAME};
pub use multiset::{MAX_MULTISET_CARDINALITY, MULTISET, MULTISET_NAME, MultisetKind, MultisetType};
pub use reference::{REF_NAME, REF_OCTETS, REFERENCE, RefType, ReferenceKind};
pub use registry::{Kind, TypeRegistry};
pub use row::{Field, ROW, ROW_NAME, RowKind, RowType};
pub use structured::{STRUCTURED, Structured, StructuredKind, StructuredType, UdtName};
pub use unregistered::{UNREGISTERED, UNREGISTERED_KIND, Unregistered, parts, unregistered};
pub use varying::{VARYING, Varying};
pub use xml::{XML, XML_NAME, XmlKind};

/// \[DESIGN\] How deep arrays and rows may be nested within a type, as
/// it is written and as its bytes or a value's are read (RULES.md R-CF-6).
pub const MAX_TYPE_NESTING: usize = 16;

/// Bytes of a number in a record or a key, a 64-bit word.
pub(crate) const NUMBER_BYTES: usize = 8;
/// The sign bit of a 64-bit word.
const SIGN: u64 = 1 << 63;

/// A key that is not one of its columns' types.
pub(crate) fn malformed() -> SqlError {
    SqlError::new(Code::Corrupt, "[DESIGN] an index key is malformed")
}

/// The first `n` bytes of `rest`, which then holds those after.
///
/// # Errors
///
/// SQLCODE -916 if `rest` is shorter.
pub(crate) fn take<'a>(rest: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (taken, after) = rest.split_at_checked(n).ok_or_else(malformed)?;
    *rest = after;
    Ok(taken)
}

/// A data type's behaviour, given the type itself (`t`) where its
/// parameters matter, such as a length or a precision and scale. Each
/// method speaks for values of its own kind. One given a value of another
/// kind fails, or answers none, as it says.
///
/// The contract (RULES.md R-SAFE-3) is this, for a type `t` of the kind and
/// values `a`, `b` of `t` as `assign` makes them. It is checked for every
/// built-in kind by `test/integration/type_contract.rs`.
/// * `t` is comparable with itself, and `assign` of `a` to `t` gives `a`
///   again.
/// * `value` reads back what `put_value` wrote, and `params` the type whose
///   parameters `put_params` wrote.
/// * `decode_record` reads back what `encode_record` wrote, which is
///   `record_width` bytes long, if that is given.
/// * `decode_key` reads back a value that compares equal to the one
///   `encode_key` wrote (-0.0 reads back as 0.0), and consumes exactly its
///   key. The keys of `a` and `b`, compared as bytes, order as `compare`
///   orders `a` and `b`.
/// * If `a` and `b` compare equal, their buckets are equal.
/// * The anchor of `a` is `a` itself, exactly.
pub trait SqlType: Send + Sync + fmt::Debug {
    /// The name it is written by, in a `<data type>`.
    fn name(&self) -> &str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has
    /// none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }

    /// \[DESIGN\] The built-in family of types it is of (`family.rs`,
    /// RULES.md D120), if any. By default it is of none.
    fn family(&self) -> Option<&'static dyn family::Family> {
        None
    }

    /// \[DESIGN\] Which kind it is (RULES.md D3083). A kind built in says
    /// so. Any other is known by its name, as it is registered.
    fn identity(&self) -> Identity<'_> {
        Identity::Named(self.name())
    }

    /// `t` as written in a `<data type>`.
    fn written(&self, t: &DataType) -> String;

    /// Whether its values are comparable with those of `other`
    /// [X3.135-1986 §4.2], as in a comparison, a union or a CASE.
    fn comparable(&self, other: &DataType) -> bool;

    /// How `a`, of its kind, compares with `b` [X3.135-1986 §5.11]. None if
    /// either is null or they are not comparable.
    fn compare(&self, a: &Value, b: &Value) -> Option<Ordering>;

    /// The hash bucket of `v`, shared by every value it compares equal
    /// with. None for the null value, which equals nothing.
    fn bucket(&self, v: &Value) -> Option<Bucket>;

    /// [ISO/IEC 9075:1992 §9.2] Store assignment of `v` to a column,
    /// parameter or target of `t`, as the rule `rule` (a citation) applies
    /// it.
    ///
    /// # Errors
    ///
    /// A data exception if `v` does not fit `t`, or cannot be assigned to
    /// it.
    fn assign(&self, v: Value, t: &DataType, rule: &str) -> Result<Value>;

    /// \[EXTENSION\] Whether a character string is stored in a type of it
    /// by store assignment (RULES.md D53). The string is made a value of it
    /// as `cast` makes one, then given to `assign`. The binder takes a
    /// character string where a value of it is assigned [ISO/IEC 9075:1992
    /// §9.2 SR2] only if so. By default it is not, and a character string
    /// becomes one only by CAST. A built-in kind keeps the default, because
    /// its assignments are the standard's.
    fn assigns_text(&self) -> bool {
        false
    }

    /// [ISO/IEC 9075:1992 §6.10] `v` cast to `t`.
    ///
    /// # Errors
    ///
    /// A data exception if `v` has no value of `t`.
    fn cast(&self, v: Value, t: &DataType) -> Result<Value>;

    /// [ISO/IEC 9075:1992 §6.10] `cast`, and the warning it raises, a
    /// completion condition [§3.3.4.1], if it raises one. One is raised as
    /// a string is cut \[GR5c ii, GR5d, GR6c ii\], or a binary string
    /// [ISO/IEC 9075-2:2023 §6.13 GR13]. By default it is `cast`, raising
    /// none.
    ///
    /// # Errors
    ///
    /// As `cast`.
    fn cast_warned(&self, v: Value, t: &DataType) -> Result<(Value, Option<SqlState>)> {
        self.cast(v, t).map(|cast| (cast, None))
    }

    /// \[EXTENSION\] [ISO/IEC 9075-2:2023 §4.9.6] What CAST of `v` to `to`
    /// casts instead, as a transform group's FROM SQL gives it. None by default.
    fn lowered(&self, _v: &Value, _to: &DataType) -> Option<Value> {
        None
    }

    /// How `v`, of its kind, is written as a `<literal>`.
    fn literal(&self, v: &Value) -> String;

    /// `v`, of its kind, as characters. It is as `v` is shown, and as CAST
    /// to a character string gives it.
    fn text(&self, v: &Value) -> String;

    /// `v` as a number on a line, for interpolating within a histogram's
    /// bucket, if its kind has one.
    fn position(&self, v: &Value) -> Option<f64>;

    /// [ISO/IEC 9075:1992 §21.3.5] How the Information Schema describes `t`.
    fn descriptor(&self, t: &DataType) -> Descriptor;

    /// Appends `v`'s bytes, of its kind, to `out`. They are for the log, the
    /// catalog and the wire, which read them back with `value`.
    fn put_value(&self, v: &Value, out: &mut Vec<u8>);

    /// Reads a value `put_value` wrote.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the bytes are not a value of its kind.
    fn value(&self, r: &mut Reader<'_>) -> Result<Value>;

    /// Whether a type of it may be written with `params`, `name(a [, b])`
    /// (RULES.md D53). By default it may be written with none.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it may not.
    fn check_params(&self, params: &[u32]) -> Result<()> {
        if params.is_empty() {
            return Ok(());
        }
        Err(SqlError::new(Code::SyntaxRule, format!("[DESIGN] the type {} takes no parameters", self.name())))
    }

    /// \[EXTENSION\] The number a word, or `*`, written as parameter `at`
    /// (from 0) of a type of it stands for, if it takes one there (RULES.md
    /// D53). The word is upper case, as read. By default there is none, and
    /// the kind takes unsigned integers alone.
    fn param_word(&self, _at: usize, _word: &str) -> Option<u32> {
        None
    }

    /// \[EXTENSION\] The parameters a type of it keeps of those written,
    /// each a number or as `param_word` gave it. They are at most
    /// `MAX_PARAMS`, and `check_params` is then given them. None if no type
    /// of it is written so. By default they are as written.
    fn pack_params(&self, written: &[u32]) -> Option<Vec<u32>> {
        Some(written.to_vec())
    }

    /// \[EXTENSION\] Whether its values are ordered and grouped. Such values
    /// are compared by `<`, `=` and the rest, sorted, grouped, made distinct
    /// and keyed. A kind that says not keeps `compare` for its own use
    /// alone, and the binder refuses every ordering, grouping and key of a
    /// type of it. By default they are ordered.
    fn ordered(&self) -> bool {
        true
    }

    /// Appends `t`'s parameters to `out`, which `params` reads back.
    fn put_params(&self, t: &DataType, out: &mut Vec<u8>);

    /// Reads a type of its kind whose parameters `put_params` wrote.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the bytes are not its parameters.
    fn params(&self, r: &mut Reader<'_>) -> Result<DataType>;

    /// The width every value of `t` takes in a record, if they all take
    /// one. None for a value of variable length. The record keeps a column
    /// of a width past `engine::record::IN_PLACE_MOST` with those of
    /// varying width, not in its fixed part (RULES.md D1608).
    fn record_width(&self, t: &DataType) -> Option<usize>;

    /// The bytes of `v`, not null, as a column of `t` in a record. They are
    /// of the width `record_width` says, if it says one.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `v` is not a value of `t`.
    fn encode_record(&self, v: &Value, t: &DataType) -> Result<Vec<u8>>;

    /// As `encode_record`, the bytes appended to `out`. A kind a record
    /// holds often writes them there, so a row's record is written in place
    /// and no value's bytes are allocated apart.
    ///
    /// # Errors
    ///
    /// As `encode_record`, with `out` then as it was.
    fn encode_record_into(&self, v: &Value, t: &DataType, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.encode_record(v, t)?);
        Ok(())
    }

    /// The value of a column of `t` whose record bytes are `field`. None if
    /// they are not one.
    fn decode_record(&self, field: &[u8], t: &DataType) -> Option<Value>;

    /// Appends the key of `v`, not null, as a column of `t` to `out`. The
    /// key's bytes, compared as unsigned bytes from the first, order keys
    /// as their values compare, and no other value's key begins with them.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `v` is not a value of `t`.
    fn encode_key(&self, v: &Value, t: &DataType, out: &mut Vec<u8>) -> Result<()>;

    /// The value of a column of `t` whose key begins `rest`, which then
    /// holds the bytes after it.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `rest` begins with no key of `t`.
    fn decode_key(&self, rest: &mut &[u8], t: &DataType) -> Result<Value>;

    /// The greatest value of `t` not above `v`, and whether it is `v`
    /// itself. It is the anchor among a column's keys of a value not of the
    /// column's type (`engine::key::anchor`). None if `v` is of a kind not
    /// comparable with `t`.
    fn anchor(&self, v: &Value, t: &DataType) -> Option<(Value, bool)>;
}

/// A type beyond the standard (RULES.md D53). It is its kind, a plug-in's
/// registered with the database, and its parameters.
#[derive(Debug, Clone, Copy)]
pub struct ExtensionType {
    /// Its kind.
    pub kind: Kind,
    /// Its parameters, as written.
    pub params: TypeParams,
}

/// Two extension types are the same if their kinds' names and their
/// parameters are, because a kind is registered by its name, once.
impl PartialEq for ExtensionType {
    fn eq(&self, other: &ExtensionType) -> bool {
        self.kind.name() == other.kind.name() && self.params == other.params
    }
}

/// The parameters of a type beyond the standard, as written. They are
/// none, `name(a)` or `name(a, b)`, each an unsigned integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeParams {
    /// The parameters, then `ABSENT` for each not written.
    values: [u32; MAX_PARAMS],
}

/// A parameter not written. No parameter is `u32::MAX`.
const ABSENT: u32 = u32::MAX;

/// None.
impl Default for TypeParams {
    fn default() -> TypeParams {
        TypeParams { values: [ABSENT; MAX_PARAMS] }
    }
}

/// The most parameters a type beyond the standard takes, as NUMERIC's
/// precision and scale.
pub const MAX_PARAMS: usize = 2;

impl TypeParams {
    /// `given`, if there are at most `MAX_PARAMS` of them, none `u32::MAX`.
    pub fn of(given: &[u32]) -> Option<TypeParams> {
        let mut values = [ABSENT; MAX_PARAMS];
        values.get_mut(..given.len())?.copy_from_slice(given);
        given.iter().all(|&p| p != ABSENT).then_some(TypeParams { values })
    }

    /// The parameters, in order.
    pub fn values(&self) -> &[u32] {
        let count = self.values.iter().take_while(|&&p| p != ABSENT).count();
        self.values.get(..count).unwrap_or_default()
    }
}

/// A value of a type beyond the standard (RULES.md D53). It is its kind,
/// and the bytes its kind gives it, which its kind compares, hashes and
/// encodes.
#[derive(Debug, Clone)]
pub struct ExtensionValue {
    /// Its kind.
    pub kind: &'static dyn SqlType,
    /// Its bytes, as its kind writes them.
    pub bytes: Arc<[u8]>,
}

impl DataType {
    /// Its kind, which says what it does.
    pub fn kind(&self) -> &'static dyn SqlType {
        match self {
            DataType::Character { .. } => &CHARACTER,
            DataType::Varying { .. } => &VARYING,
            DataType::Xml(_) => &XML,
            DataType::Binary { .. } => &BINARY,
            DataType::VarBinary { .. } => &BINARY_VARYING,
            DataType::Lob { kind: crate::value::lob::LobKind::Character, .. } => &CLOB,
            DataType::Lob { kind: crate::value::lob::LobKind::Binary, .. } => &BLOB,
            DataType::Boolean => &BOOLEAN,
            DataType::Date => &DATE,
            DataType::Time { zoned: false, .. } => &TIME,
            DataType::Time { zoned: true, .. } => &TIME_ZONED,
            DataType::Timestamp { zoned: false, .. } => &TIMESTAMP,
            DataType::Timestamp { zoned: true, .. } => &TIMESTAMP_ZONED,
            DataType::Interval(q) => interval::kind_of(*q),
            DataType::Exact { .. } => &EXACT,
            DataType::Approximate { .. } => &APPROXIMATE,
            DataType::DecFloat { .. } => &DECFLOAT,
            DataType::Array(_) => &ARRAY,
            DataType::Multiset(_) => &MULTISET,
            DataType::Row(_) => &ROW,
            DataType::Distinct(_) => &DISTINCT,
            DataType::Structured(_) => &STRUCTURED,
            DataType::Reference(_) => &REFERENCE,
            DataType::Json => &JSON,
            DataType::Extension(e) => *e.kind,
        }
    }
}

/// The hot paths of a row's columns, a record's bytes and a key's, each
/// way. A call to a built-in kind is made directly, so it is inlined.
impl DataType {
    /// Its kind's `encode_record`.
    ///
    /// # Errors
    ///
    /// As `SqlType::encode_record` says.
    pub fn encode_record(&self, v: &Value) -> Result<Vec<u8>> {
        match self {
            DataType::Character { .. } => CHARACTER.encode_record(v, self),
            DataType::Varying { .. } => VARYING.encode_record(v, self),
            DataType::Xml(_) => XML.encode_record(v, self),
            DataType::Binary { .. } => BINARY.encode_record(v, self),
            DataType::VarBinary { .. } => BINARY_VARYING.encode_record(v, self),
            DataType::Boolean
            | DataType::Lob { .. }
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Array(_)
            | DataType::Multiset(_)
            | DataType::Row(_)
            | DataType::Distinct(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Json => self.kind().encode_record(v, self),
            DataType::Exact { .. } => EXACT.encode_record(v, self),
            DataType::Approximate { .. } => APPROXIMATE.encode_record(v, self),
            DataType::DecFloat { .. } => DECFLOAT.encode_record(v, self),
            DataType::Extension(e) => e.kind.encode_record(v, self),
        }
    }

    /// Its kind's `decode_record`.
    pub fn decode_record(&self, field: &[u8]) -> Option<Value> {
        match self {
            DataType::Character { .. } => CHARACTER.decode_record(field, self),
            DataType::Varying { .. } => VARYING.decode_record(field, self),
            DataType::Xml(_) => XML.decode_record(field, self),
            DataType::Binary { .. } => BINARY.decode_record(field, self),
            DataType::VarBinary { .. } => BINARY_VARYING.decode_record(field, self),
            DataType::Boolean
            | DataType::Lob { .. }
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Array(_)
            | DataType::Multiset(_)
            | DataType::Row(_)
            | DataType::Distinct(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Json => self.kind().decode_record(field, self),
            DataType::Exact { .. } => EXACT.decode_record(field, self),
            DataType::Approximate { .. } => APPROXIMATE.decode_record(field, self),
            DataType::DecFloat { .. } => DECFLOAT.decode_record(field, self),
            DataType::Extension(e) => e.kind.decode_record(field, self),
        }
    }

    /// Its kind's `encode_key`.
    ///
    /// # Errors
    ///
    /// As `SqlType::encode_key` says.
    pub fn encode_key(&self, v: &Value, out: &mut Vec<u8>) -> Result<()> {
        match self {
            DataType::Character { .. } => CHARACTER.encode_key(v, self, out),
            DataType::Varying { .. } => VARYING.encode_key(v, self, out),
            DataType::Xml(_) => XML.encode_key(v, self, out),
            DataType::Binary { .. } => BINARY.encode_key(v, self, out),
            DataType::VarBinary { .. } => BINARY_VARYING.encode_key(v, self, out),
            DataType::Boolean
            | DataType::Lob { .. }
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Array(_)
            | DataType::Multiset(_)
            | DataType::Row(_)
            | DataType::Distinct(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Json => self.kind().encode_key(v, self, out),
            DataType::Exact { .. } => EXACT.encode_key(v, self, out),
            DataType::Approximate { .. } => APPROXIMATE.encode_key(v, self, out),
            DataType::DecFloat { .. } => DECFLOAT.encode_key(v, self, out),
            DataType::Extension(e) => e.kind.encode_key(v, self, out),
        }
    }

    /// Its kind's `decode_key`.
    ///
    /// # Errors
    ///
    /// As `SqlType::decode_key` says.
    pub fn decode_key(&self, rest: &mut &[u8]) -> Result<Value> {
        match self {
            DataType::Character { .. } => CHARACTER.decode_key(rest, self),
            DataType::Varying { .. } => VARYING.decode_key(rest, self),
            DataType::Xml(_) => XML.decode_key(rest, self),
            DataType::Binary { .. } => BINARY.decode_key(rest, self),
            DataType::VarBinary { .. } => BINARY_VARYING.decode_key(rest, self),
            DataType::Boolean
            | DataType::Lob { .. }
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Array(_)
            | DataType::Multiset(_)
            | DataType::Row(_)
            | DataType::Distinct(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Json => self.kind().decode_key(rest, self),
            DataType::Exact { .. } => EXACT.decode_key(rest, self),
            DataType::Approximate { .. } => APPROXIMATE.decode_key(rest, self),
            DataType::DecFloat { .. } => DECFLOAT.decode_key(rest, self),
            DataType::Extension(e) => e.kind.decode_key(rest, self),
        }
    }
}

impl Value {
    /// The kind of type it is a value of. None for the null value, which is
    /// of every type.
    pub fn kind(&self) -> Option<&'static dyn SqlType> {
        match self {
            Value::Null => None,
            Value::Char(_) => Some(&CHARACTER),
            Value::Xml(_) => Some(&XML),
            Value::Exact(_) => Some(&EXACT),
            Value::Approx(_) => Some(&APPROXIMATE),
            Value::DecFloat(_) => Some(&DECFLOAT),
            Value::Binary(_) => Some(&BINARY_VARYING),
            Value::Lob(l) => Some(match l.kind() {
                crate::value::lob::LobKind::Character => &CLOB,
                crate::value::lob::LobKind::Binary => &BLOB,
            }),
            Value::Bool(_) => Some(&BOOLEAN),
            Value::Datetime(d) => Some(datetime::kind_of(d)),
            Value::Interval(i) => Some(interval::kind_of(i.qualifier)),
            Value::Array(_) => Some(&ARRAY),
            Value::Multiset(_) => Some(&MULTISET),
            Value::Row(_) => Some(&ROW),
            Value::Structured(_) => Some(&STRUCTURED),
            Value::Reference(_) => Some(&REFERENCE),
            Value::Json(_) => Some(&JSON),
            Value::Extension(e) => Some(e.kind),
        }
    }
}

// Unit tests of the kinds' refusals, unregistered values, registries, and
// CHARACTER VARYING's keys (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
