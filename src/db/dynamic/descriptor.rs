//! [ISO/IEC 9075:1992 §17.1] SQL descriptor areas and their item
//! descriptor areas. This module holds the fields of Table 17 and the codes
//! of Tables 18 to 20. It describes a data type in them \[§17.9 GR3e,
//! GR4e\]. It reads the data type their fields describe, if valid \[SR3\],
//! and tells whether a value's or a target's type matches it \[SR2\].
//!
//! A field never set reads as 0, or as the empty string, and DATA as the
//! null value. What an undefined value reads as is
//! implementation-dependent \[§17.2 GR2\].

use std::collections::BTreeMap;

use crate::ast::DescriptorItem;
use crate::catalog::QualifiedName;
use crate::parser::descriptor_type;
use crate::system::INFORMATION_SCHEMA;
use crate::value::datetime::Field;
use crate::value::types::MAX_TYPE_NESTING;
use crate::value::{DataType, Decimal, Spelled, Value, spelling};

pub(super) mod code;

/// [ISO/IEC 9075:1992 §17.1 Table 19] The codes of the datetime types, in
/// order DATE, TIME, TIMESTAMP, TIME WITH TIME ZONE and TIMESTAMP WITH TIME
/// ZONE, with the type each writes.
const DATETIME_CODES: [(i64, &str); 5] =
    [(1, "DATE"), (2, "TIME({p})"), (3, "TIMESTAMP({p})"), (4, "TIME({p}) WITH TIME ZONE"), (5, "TIMESTAMP({p}) WITH TIME ZONE")];

/// [ISO/IEC 9075:1992 §17.1 Table 20] The codes of the `<interval
/// qualifier>`s.
const INTERVAL_CODES: [(i64, Field, Field); 13] = [
    (1, Field::Year, Field::Year),
    (2, Field::Month, Field::Month),
    (3, Field::Day, Field::Day),
    (4, Field::Hour, Field::Hour),
    (5, Field::Minute, Field::Minute),
    (6, Field::Second, Field::Second),
    (7, Field::Year, Field::Month),
    (8, Field::Day, Field::Hour),
    (9, Field::Day, Field::Minute),
    (10, Field::Day, Field::Second),
    (11, Field::Hour, Field::Minute),
    (12, Field::Hour, Field::Second),
    (13, Field::Minute, Field::Second),
];

/// [ISO/IEC 9075:1992 §6.1 SR27] The length in positions of a DATE.
const DATE_POSITIONS: i64 = 10;
/// [ISO/IEC 9075:1992 §6.1 SR27] The length in positions of a TIME,
/// without a fraction of a second.
const TIME_POSITIONS: i64 = 8;
/// [ISO/IEC 9075:1992 §6.1 SR27] The length in positions of a TIME WITH
/// TIME ZONE, without a fraction of a second.
const TIME_ZONED_POSITIONS: i64 = 14;
/// [ISO/IEC 9075:1992 §6.1 SR27] The length in positions of a TIMESTAMP,
/// without a fraction of a second.
const TIMESTAMP_POSITIONS: i64 = 19;
/// [ISO/IEC 9075:1992 §6.1 SR27] The length in positions of a TIMESTAMP
/// WITH TIME ZONE, without a fraction of a second.
const TIMESTAMP_ZONED_POSITIONS: i64 = 25;

/// [ISO/IEC 9075:1992 §10.4 SR3, §21.3.23 Description 5] The name of the
/// one character set, SQL_TEXT, of INFORMATION_SCHEMA, and of its one
/// collation. It is a character string's \[§17.9 GR3e iv 1\], and the
/// SQL-session's default \[§17.5 GR5a\].
pub(super) const SQL_TEXT: &str = "SQL_TEXT";

/// The fields of a character set's name.
const CHARACTER_SET: [DescriptorItem; 3] =
    [DescriptorItem::CharacterSetCatalog, DescriptorItem::CharacterSetSchema, DescriptorItem::CharacterSetName];
/// The fields of a collation's name.
const COLLATION: [DescriptorItem; 3] = [DescriptorItem::CollationCatalog, DescriptorItem::CollationSchema, DescriptorItem::CollationName];

/// [ISO/IEC 9075:1992 §17.1] An item descriptor area.
#[derive(Debug, Clone, Default)]
pub(super) struct Item {
    /// The fields set.
    fields: BTreeMap<DescriptorItem, Value>,
    /// The type described when no field gives it. That is a plug-in's, of
    /// a TYPE less than 0 (RULES.md D53), or an XML type.
    extension: Option<DataType>,
}

/// The `i64` `n` as an exact value of scale 0.
pub(super) fn exact(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// The value of the `usize` `n`, a count or length of a value held in
/// memory. Such a value is at most `isize::MAX` bytes, so `i64::MAX` is
/// never reached on a 64-bit target.
pub(super) fn number(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl Item {
    /// The value of field `f`.
    pub(super) fn get(&self, f: DescriptorItem) -> Value {
        if let Some(v) = self.fields.get(&f) {
            return v.clone();
        }
        if f == DescriptorItem::Data {
            Value::Null
        } else if is_text(f) {
            Value::Char(String::new().into())
        } else {
            exact(0)
        }
    }

    /// The value of the numeric field `f`. Each is set from an `i64`, by
    /// `set_number` or by SET DESCRIPTOR through `field_whole`, so it is
    /// read back exact.
    pub(super) fn number(&self, f: DescriptorItem) -> i64 {
        match self.fields.get(&f) {
            Some(Value::Exact(d)) => i64::try_from(d.units).unwrap_or(i64::MIN),
            Some(_) | None => 0,
        }
    }

    /// [ISO/IEC 9075-2:2023 §20.1 SR3] Its LEVEL.
    pub(super) fn level(&self) -> i64 {
        self.number(DescriptorItem::Level)
    }

    /// Its TYPE.
    pub(super) fn code(&self) -> i64 {
        self.number(DescriptorItem::Type)
    }

    /// The value of the character string field `f`.
    pub(super) fn text(&self, f: DescriptorItem) -> String {
        match self.fields.get(&f) {
            Some(Value::Char(s)) => s.to_string(),
            Some(_) | None => String::new(),
        }
    }

    /// Sets field `f` to `v`.
    pub(super) fn set(&mut self, f: DescriptorItem, v: Value) {
        self.fields.insert(f, v);
    }

    /// Sets the numeric field `f` to `n`.
    pub(super) fn set_number(&mut self, f: DescriptorItem, n: i64) {
        self.set(f, exact(n));
    }

    /// Makes field `f` undefined.
    pub(super) fn forget(&mut self, f: DescriptorItem) {
        self.fields.remove(&f);
    }

    /// Makes every field but `kept` undefined, and the type described too.
    pub(super) fn keep_only(&mut self, kept: &[DescriptorItem]) {
        self.fields.retain(|f, _| kept.contains(f));
        self.extension = None;
    }

    /// [ISO/IEC 9075-2:2023 §20.5 GR4c iii 1] Puts the default collation of
    /// SQL_TEXT, of its own name, in its COLLATION fields.
    pub(super) fn default_collation(&mut self, catalog: &str) {
        self.sql_text(COLLATION, catalog);
    }

    /// [ISO/IEC 9075-2:2023 §20.6 GR7h iii 2] Copies the type `other`
    /// describes beyond its fields, a type of this implementation, so this
    /// item describes it too.
    pub(super) fn copy_described(&mut self, other: &Item) {
        self.extension.clone_from(&other.extension);
    }

    /// Puts the name of three parts `parts` in the fields `fields`.
    fn names(&mut self, fields: [DescriptorItem; 3], parts: [&str; 3]) {
        for (f, part) in fields.into_iter().zip(parts) {
            self.set(f, Value::Char(part.into()));
        }
    }

    /// Puts the three-part name of SQL_TEXT in the fields `fields`.
    fn sql_text(&mut self, fields: [DescriptorItem; 3], catalog: &str) {
        self.names(fields, [catalog, INFORMATION_SCHEMA, SQL_TEXT]);
    }

    /// [ISO/IEC 9075:1992 §17.5 GR5a] Puts the SQL-session's default
    /// character set, SQL_TEXT, in its CHARACTER_SET fields.
    pub(super) fn default_character_set(&mut self, catalog: &str) {
        self.sql_text(CHARACTER_SET, catalog);
    }

    /// [ISO/IEC 9075:1992 §17.9 GR3e, GR4e] The descriptor of a column or a
    /// `<dynamic parameter specification>` of type `t`, named `name` if it
    /// has a name not implementation-dependent, NULLABLE as `nullable`, of
    /// the catalog `catalog`. NAME of one unnamed is the empty string.
    /// KEY_MEMBER is 0, as of a parameter or a subordinate item [ISO/IEC
    /// 9075-2:2023 §20.10 GR7c ii 3, iii 3], unless DESCRIBE sets it.
    pub(super) fn described(t: DataType, name: Option<&str>, nullable: bool, catalog: &str) -> Item {
        let mut item = Item::default();
        item.set_number(DescriptorItem::KeyMember, 0);
        item.set_number(DescriptorItem::Type, type_code(&t));
        item.set_number(DescriptorItem::Nullable, i64::from(nullable));
        item.set(DescriptorItem::Name, Value::Char(name.unwrap_or_default().into()));
        item.set_number(DescriptorItem::Unnamed, i64::from(name.is_none()));
        item.describe_type(t, catalog);
        item
    }

    /// [ISO/IEC 9075-2:2023 §20.10 GR7e iv to vi] (RULES.md D977) Sets the
    /// fields of a `?` of a CALL of the procedure of specific name
    /// `specific`, in catalog `catalog`. They are the code of its
    /// parameter's mode \[Table 33\], the parameter's ordinal position, and
    /// the procedure's specific name.
    pub(super) fn describe_call(&mut self, (mode, ordinal): (u8, u32), specific: &QualifiedName, catalog: &str) {
        self.set_number(DescriptorItem::ParameterMode, i64::from(mode));
        self.set_number(DescriptorItem::ParameterOrdinalPosition, i64::from(ordinal));
        self.names(PARAMETER_SPECIFIC, [catalog, specific.auth.as_str(), specific.ident.as_str()]);
    }

    /// [ISO/IEC 9075-2:2023 §20.10 GR7d i, ii] Sets the fields of a large
    /// object type of `kind` and `length`. LENGTH is its maximum length and
    /// OCTET_LENGTH is `octets`. A character one also takes its character
    /// set and collation.
    fn describe_lob(&mut self, kind: crate::value::lob::LobKind, length: u64, octets: i64, catalog: &str) {
        // At most MAX_LOB_LENGTH, so it is exact.
        self.set_number(DescriptorItem::Length, i64::try_from(length).unwrap_or(i64::MAX));
        self.set_number(DescriptorItem::OctetLength, octets);
        if kind == crate::value::lob::LobKind::Character {
            self.sql_text(CHARACTER_SET, catalog);
            self.sql_text(COLLATION, catalog);
        }
    }

    /// [ISO/IEC 9075-2:2023 §20.10 GR7d ix] Sets the fields of the
    /// reference type `r`. They are its referenced type's name, its
    /// scope's, and LENGTH and OCTET_LENGTH as its octets (IV071).
    fn describe_reference(&mut self, r: &crate::value::types::RefType, catalog: &str) {
        let named = &r.referenced.name;
        self.names(USER_DEFINED_TYPE, [catalog, named.schema.as_str(), named.name.as_str()]);
        if let Some(scope) = &r.scope {
            self.names(SCOPE, [catalog, scope.schema.as_str(), scope.name.as_str()]);
        }
        let length = number(crate::value::types::REF_OCTETS);
        self.set_number(DescriptorItem::Length, length);
        self.set_number(DescriptorItem::OctetLength, length);
    }

    /// [ISO/IEC 9075:1992 §17.9 GR3e iv, GR4e iv] Sets the fields of `t`
    /// that its TYPE says.
    fn describe_type(&mut self, t: DataType, catalog: &str) {
        let octets = t.kind().descriptor(&t).octets.map(|o| number(usize::try_from(o).unwrap_or(usize::MAX)));
        match t {
            DataType::Character { length, .. } | DataType::Varying { length, .. } => {
                self.set_number(DescriptorItem::Length, i64::from(length));
                self.set_number(DescriptorItem::OctetLength, octets.unwrap_or(0));
                self.sql_text(CHARACTER_SET, catalog);
                self.sql_text(COLLATION, catalog);
            }
            // [ISO/IEC 9075-2:2023 §20.10 GR7d ii] LENGTH and OCTET_LENGTH are
            // the length in octets.
            DataType::Binary { length } | DataType::VarBinary { length } => {
                self.set_number(DescriptorItem::Length, i64::from(length));
                self.set_number(DescriptorItem::OctetLength, octets.unwrap_or(0));
            }
            DataType::Lob { kind, length, .. } => self.describe_lob(kind, length, octets.unwrap_or(0), catalog),
            DataType::Exact { precision, scale, .. } => {
                self.set_number(DescriptorItem::Precision, i64::from(precision));
                self.set_number(DescriptorItem::Scale, i64::from(scale));
            }
            // [ISO/IEC 9075-2:2023 §20.10 GR7d iv, v] PRECISION is its precision.
            DataType::Approximate { precision, .. } | DataType::DecFloat { precision } => {
                self.set_number(DescriptorItem::Precision, i64::from(precision));
            }
            DataType::Date | DataType::Time { .. } | DataType::Timestamp { .. } => {
                let (code, positions, precision) = datetime_shape(&t);
                self.set_number(DescriptorItem::Length, positions);
                self.set_number(DescriptorItem::DatetimeIntervalCode, code);
                self.set_number(DescriptorItem::Precision, precision);
            }
            DataType::Interval(q) => {
                let code = INTERVAL_CODES.iter().find(|(_, s, e)| (*s, *e) == (q.start, q.end)).map_or(0, |(c, _, _)| *c);
                self.set_number(DescriptorItem::DatetimeIntervalCode, code);
                self.set_number(DescriptorItem::DatetimeIntervalPrecision, i64::from(q.leading));
                self.set_number(DescriptorItem::Precision, i64::from(q.fraction));
            }
            // [ISO/IEC 9075-2:2023 §20.1 SR6j, SR6r] BOOLEAN takes TYPE alone.
            // So does a multiset, whose subordinate item describes its
            // element type.
            DataType::Boolean | DataType::Multiset(_) => {}
            // [ISO/IEC 9075-2:2023 §20.10 GR7d x, xi] A row type takes DEGREE,
            // and an array type takes CARDINALITY its maximum. The
            // subordinate items describe the rest (`nested.rs`).
            DataType::Row(r) => self.set_number(DescriptorItem::Degree, number(r.fields.len())),
            DataType::Array(a) => self.set_number(DescriptorItem::Cardinality, i64::from(a.max)),
            // [ISO/IEC 9075-2:2023 §20.10 GR7d viii] Its name and category.
            DataType::Distinct(d) => {
                self.names(USER_DEFINED_TYPE, [catalog, d.schema.as_str(), d.name.as_str()]);
                self.set_number(DescriptorItem::UserDefinedTypeCode, code::DISTINCT);
            }
            DataType::Structured(s) => {
                self.names(USER_DEFINED_TYPE, [catalog, s.name.schema.as_str(), s.name.name.as_str()]);
                self.set_number(DescriptorItem::UserDefinedTypeCode, code::STRUCTURED);
            }
            DataType::Reference(r) => self.describe_reference(&r, catalog),
            DataType::Json | DataType::Extension(_) | DataType::Xml(_) => self.extension = Some(t),
        }
    }

    /// [ISO/IEC 9075:1992 §17.1 SR3] The data type its fields describe, if
    /// it is valid, of the catalog `catalog`. TYPE must be a code of Table
    /// 18, and the fields its type takes valid for it. A character string's
    /// must be of SQL_TEXT.
    pub(super) fn data_type(&self, catalog: &str) -> Option<DataType> {
        let n = |f| self.number(f);
        let (length, precision, scale) = (n(DescriptorItem::Length), n(DescriptorItem::Precision), n(DescriptorItem::Scale));
        let text = match n(DescriptorItem::Type) {
            code::CHARACTER | code::VARYING | code::CLOB => {
                let set: Vec<String> = CHARACTER_SET.iter().map(|f| self.text(*f)).collect();
                if set != [catalog, INFORMATION_SCHEMA, SQL_TEXT] {
                    return None;
                }
                let rest = match n(DescriptorItem::Type) {
                    code::VARYING => " VARYING",
                    code::CLOB => " LARGE OBJECT",
                    _ => "",
                };
                format!("CHARACTER{rest}({length})")
            }
            // [ISO/IEC 9075-2:2023 §20.1 SR6c] BINARY LARGE OBJECT(LENGTH).
            code::BLOB => format!("BINARY LARGE OBJECT({length})"),
            code::NUMERIC => format!("NUMERIC({precision}, {scale})"),
            code::DECIMAL => format!("DECIMAL({precision}, {scale})"),
            code::INTEGER => "INTEGER".to_owned(),
            code::SMALLINT => "SMALLINT".to_owned(),
            // [ISO/IEC 9075-2:2023 §20.1 SR6g, SR7k] BIGINT.
            code::BIGINT => crate::value::types::BIGINT_NAME.to_owned(),
            code::FLOAT => format!("FLOAT({precision})"),
            code::REAL => "REAL".to_owned(),
            code::DOUBLE_PRECISION => "DOUBLE PRECISION".to_owned(),
            // [ISO/IEC 9075-2:2023 §20.1 SR6h, SR7l] DECFLOAT(PRECISION).
            code::DECFLOAT => format!("{}({precision})", crate::value::types::DECFLOAT_NAME),
            code::BINARY => format!("BINARY({length})"),
            code::BINARY_VARYING => format!("BINARY VARYING({length})"),
            code::BOOLEAN => crate::value::types::BOOLEAN_NAME.to_owned(),
            code::DATETIME => {
                let (_, written) = DATETIME_CODES.iter().find(|(c, _)| *c == n(DescriptorItem::DatetimeIntervalCode))?;
                written.replace("{p}", &precision.to_string())
            }
            code::INTERVAL => self.interval_text()?,
            code::EXTENSION => return self.extension.clone(),
            // [ISO/IEC 9075-14:2006 draft §17.1 GR1] XML is the type it was
            // set from, if one was, or else XML(SEQUENCE) (RULES.md D106).
            code::XML => {
                return Some(
                    self.extension.clone().filter(|t| matches!(t, DataType::Xml(_))).unwrap_or(DataType::Xml(crate::value::xml::IMPLICIT)),
                );
            }
            _ => return None,
        };
        descriptor_type(&text)
    }

    /// [ISO/IEC 9075:1992 §17.1 SR3h] The `<interval type>` its
    /// DATETIME_INTERVAL_CODE, DATETIME_INTERVAL_PRECISION and PRECISION
    /// write.
    fn interval_text(&self) -> Option<String> {
        let (_, start, end) = INTERVAL_CODES.iter().find(|(c, _, _)| *c == self.number(DescriptorItem::DatetimeIntervalCode))?;
        let (leading, fraction) = (self.number(DescriptorItem::DatetimeIntervalPrecision), self.number(DescriptorItem::Precision));
        Some(match (start == end, *end == Field::Second) {
            (true, true) => format!("INTERVAL SECOND({leading}, {fraction})"),
            (true, false) => format!("INTERVAL {}({leading})", field_name(*start)),
            (false, true) => format!("INTERVAL {}({leading}) TO SECOND({fraction})", field_name(*start)),
            (false, false) => format!("INTERVAL {}({leading}) TO {}", field_name(*start), field_name(*end)),
        })
    }
}

/// The name of the `<datetime field>` `f`.
fn field_name(f: Field) -> &'static str {
    match f {
        Field::Year => "YEAR",
        Field::Month => "MONTH",
        Field::Day => "DAY",
        Field::Hour => "HOUR",
        Field::Minute => "MINUTE",
        Field::Second => "SECOND",
    }
}

/// Whether `f` is a field of a character string [§17.1 Table 17; ISO/IEC
/// 9075-2:2023 §20.1, Table 29].
pub(super) fn is_text(f: DescriptorItem) -> bool {
    matches!(f, DescriptorItem::Name)
        || CHARACTER_SET.contains(&f)
        || COLLATION.contains(&f)
        || USER_DEFINED_TYPE.contains(&f)
        || PARAMETER_SPECIFIC.contains(&f)
        || SCOPE.contains(&f)
}

/// [ISO/IEC 9075-2:2023 §20.1, Table 29] The fields of a user-defined
/// type's name, its catalog, schema and identifier.
const USER_DEFINED_TYPE: [DescriptorItem; 3] =
    [DescriptorItem::UserDefinedTypeCatalog, DescriptorItem::UserDefinedTypeSchema, DescriptorItem::UserDefinedTypeName];

/// [ISO/IEC 9075-2:2023 §20.1, Table 29] The fields of the specific name of
/// the procedure a CALL's `?` is an argument of.
const PARAMETER_SPECIFIC: [DescriptorItem; 3] =
    [DescriptorItem::ParameterSpecificCatalog, DescriptorItem::ParameterSpecificSchema, DescriptorItem::ParameterSpecificName];

/// [ISO/IEC 9075-2:2023 §20.1, Table 29] The fields of a reference type's
/// scope's name.
const SCOPE: [DescriptorItem; 3] = [DescriptorItem::ScopeCatalog, DescriptorItem::ScopeSchema, DescriptorItem::ScopeName];

/// [ISO/IEC 9075:1992 §17.1 Table 18] The code of `t`.
fn type_code(t: &DataType) -> i64 {
    match t {
        DataType::Character { .. } => code::CHARACTER,
        DataType::Varying { .. } => code::VARYING,
        DataType::Exact { .. } => match spelling(t) {
            Spelled::Decimal => code::DECIMAL,
            Spelled::Integer => code::INTEGER,
            Spelled::Smallint => code::SMALLINT,
            Spelled::Bigint => code::BIGINT,
            Spelled::Numeric | Spelled::Float | Spelled::Real | Spelled::DoublePrecision => code::NUMERIC,
        },
        DataType::Approximate { .. } => match spelling(t) {
            Spelled::Real => code::REAL,
            Spelled::DoublePrecision => code::DOUBLE_PRECISION,
            Spelled::Float | Spelled::Numeric | Spelled::Decimal | Spelled::Integer | Spelled::Smallint | Spelled::Bigint => code::FLOAT,
        },
        DataType::DecFloat { .. } => code::DECFLOAT,
        DataType::Binary { .. } => code::BINARY,
        DataType::VarBinary { .. } => code::BINARY_VARYING,
        DataType::Lob { kind: crate::value::lob::LobKind::Character, .. } => code::CLOB,
        DataType::Lob { kind: crate::value::lob::LobKind::Binary, .. } => code::BLOB,
        DataType::Boolean => code::BOOLEAN,
        DataType::Date | DataType::Time { .. } | DataType::Timestamp { .. } => code::DATETIME,
        DataType::Interval(_) => code::INTERVAL,
        DataType::Row(_) => code::ROW,
        DataType::Array(_) => code::ARRAY,
        DataType::Multiset(_) => code::MULTISET,
        DataType::Distinct(_) | DataType::Structured(_) => code::USER_DEFINED,
        DataType::Reference(_) => code::REF,
        DataType::Json | DataType::Extension(_) => code::EXTENSION,
        DataType::Xml(_) => code::XML,
    }
}

/// [ISO/IEC 9075:1992 §17.9 GR3e iv 5, Table 19, §6.1 SR27] A datetime
/// type's code, its length in positions, and its precision.
fn datetime_shape(t: &DataType) -> (i64, i64, i64) {
    let with_fraction = |base: i64, p: u32| {
        let p = i64::from(p);
        base.saturating_add(if p > 0 { p.saturating_add(1) } else { 0 })
    };
    match t {
        DataType::Time { precision, zoned: false } => (2, with_fraction(TIME_POSITIONS, *precision), i64::from(*precision)),
        DataType::Timestamp { precision, zoned: false } => (3, with_fraction(TIMESTAMP_POSITIONS, *precision), i64::from(*precision)),
        DataType::Time { precision, zoned: true } => (4, with_fraction(TIME_ZONED_POSITIONS, *precision), i64::from(*precision)),
        DataType::Timestamp { precision, zoned: true } => (5, with_fraction(TIMESTAMP_ZONED_POSITIONS, *precision), i64::from(*precision)),
        DataType::Date
        | DataType::Character { .. }
        | DataType::Varying { .. }
        | DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Interval(_)
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Distinct(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => (1, DATE_POSITIONS, 0),
    }
}

/// [ISO/IEC 9075:1992 §17.1 SR2] Whether a value's type `t`, or a target's
/// if `target`, matches the type `described`. A number matches one of the
/// same name, precision and scale. A fixed-length string matches one of the
/// same length. A varying one matches one of the same length, or a target
/// of no shorter.
///
/// \[DESIGN\] SR2 lists no datetime, interval or plug-in's type, so one
/// matches the type it is. [ISO/IEC 9075-2:2023 §20.1 SR7t, SR7u] A row
/// type matches one of the same degree whose fields' types match. An array
/// type matches one whose element type matches, of the same maximum
/// cardinality, or for a target of one no less. A multiset type matches
/// one whose element type matches \[SR7w\].
pub(super) fn matches(described: &DataType, t: &DataType, target: bool) -> bool {
    matches_at(described, t, target, 0)
}

/// `matches`, `depth` deep in composite types, as deep as they nest at
/// most (RULES.md R-CF-6).
fn matches_at(described: &DataType, t: &DataType, target: bool, depth: usize) -> bool {
    if depth > MAX_TYPE_NESTING {
        return false;
    }
    if let (DataType::Row(r), DataType::Row(its)) = (described, t) {
        let paired = r.fields.len() == its.fields.len();
        return paired
            && r.fields.iter().zip(&its.fields).all(|(f, g)| matches_at(&f.data_type, &g.data_type, target, depth.saturating_add(1)));
    }
    if let (DataType::Array(a), DataType::Array(its)) = (described, t) {
        let max = its.max == a.max || (target && its.max > a.max);
        return max && matches_at(&a.element, &its.element, target, depth.saturating_add(1));
    }
    if let (DataType::Multiset(m), DataType::Multiset(its)) = (described, t) {
        return matches_at(&m.element, &its.element, target, depth.saturating_add(1));
    }
    let named = std::mem::discriminant(&spelling(described)) == std::mem::discriminant(&spelling(t));
    match (described, t) {
        (DataType::Exact { precision, scale, .. }, DataType::Exact { precision: its_precision, scale: its_scale, .. }) => {
            named
                && (matches!(spelling(t), Spelled::Integer | Spelled::Smallint | Spelled::Bigint)
                    || (precision, scale) == (its_precision, its_scale))
        }
        (DataType::Approximate { precision, .. }, DataType::Approximate { precision: its_precision, .. }) => {
            named && (!matches!(spelling(t), Spelled::Float) || precision == its_precision)
        }
        (DataType::Character { length, units }, DataType::Character { length: its_length, units: its_units }) => {
            (length, units) == (its_length, its_units)
        }
        (DataType::Binary { length }, DataType::Binary { length: its_length }) => length == its_length,
        (DataType::Varying { length, units }, DataType::Varying { length: its_length, units: its_units }) => {
            units == its_units && (its_length == length || (target && its_length > length))
        }
        (DataType::VarBinary { length }, DataType::VarBinary { length: its_length }) => {
            its_length == length || (target && its_length > length)
        }
        // [ISO/IEC 9075-14:2006 draft §17.1 GR1] XML is one code, 137, of no
        // modifiers. So an item of it matches any XML type.
        (DataType::Xml(_), DataType::Xml(_)) => true,
        (_, _) => described == t,
    }
}

/// [ISO/IEC 9075:1992 §17.1] An SQL descriptor area. It holds its
/// occurrences of item descriptor areas \[§17.2 GR2\], COUNT, and the items
/// set.
#[derive(Debug, Clone)]
pub(crate) struct Descriptor {
    /// The `<occurrences>` it was allocated with.
    pub(super) occurrences: i64,
    /// COUNT [§17.4 GR7a, §17.5 GR3a].
    pub(super) count: i64,
    /// [ISO/IEC 9075-2:2023 §20.10 GR6b] TOP_LEVEL_COUNT, the number of the
    /// items DESCRIBE set that are of LEVEL 0.
    pub(super) top_level: i64,
    /// [ISO/IEC 9075-2:2023 §20.10 GR6d] KEY_TYPE, as DESCRIBE set it.
    pub(super) key_type: i64,
    /// Its item descriptor areas set, by number, from 1.
    pub(super) items: BTreeMap<i64, Item>,
}

impl Descriptor {
    /// A descriptor area of `occurrences` items, each undefined.
    pub(super) fn new(occurrences: i64) -> Descriptor {
        Descriptor { occurrences, count: 0, top_level: 0, key_type: 0, items: BTreeMap::new() }
    }

    /// A copy of its `n`-th item descriptor area, or an undefined one.
    pub(super) fn item(&self, n: i64) -> Item {
        self.items.get(&n).cloned().unwrap_or_default()
    }

    /// LEVEL of its `n`-th item descriptor area, read in place. An
    /// undefined one's is 0.
    pub(super) fn level_of(&self, n: i64) -> i64 {
        self.items.get(&n).map_or(0, Item::level)
    }

    /// [ISO/IEC 9075:1992 §17.9 GR3c-e, GR4c-e; ISO/IEC 9075-2:2023 §20.10
    /// GR6] Describes `items` in it. COUNT is their number, TOP_LEVEL_COUNT
    /// is `top`, the number of LEVEL 0, and KEY_TYPE is `key_type`. They are
    /// its first item descriptor areas, unless there are more than its
    /// occurrences. Returns whether there were more.
    pub(super) fn describe(&mut self, items: Vec<Item>, (top, key_type): (usize, i64)) -> bool {
        let d = number(items.len());
        self.count = d;
        self.top_level = number(top);
        self.key_type = key_type;
        if d > self.occurrences {
            return true;
        }
        for (n, item) in (1..).zip(items) {
            self.items.insert(n, item);
        }
        false
    }
}
