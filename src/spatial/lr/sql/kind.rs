//! [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §15] The thirteen linear
//! referencing types as kinds of type built in (RULES.md D53), as VECTOR
//! and FULLTEXT are, of no family (D131). A value's bytes are its stored
//! form (`LrValue::encode`), its most specific type in them.
//!
//! [§15.3.1, §15.4.1, §15.5.1] ST_LRFeature, ST_LRCurve and
//! ST_LRDirectedEdge are UNDER ST_LinearElement, so a value of each is
//! assigned to a site of ST_LinearElement as it is [ISO/IEC 9075-2:2023
//! §9.2 SR3]. The types declare no ordering, so their values are
//! compared by no operator, sorted, grouped nor keyed; the bytes are
//! compared only where the engine keeps them.

use std::cmp::Ordering;
use std::sync::Arc;

use super::super::{ALL, KINDS, LrKind, LrValue};
use super::text_of;
use crate::bytes::{Put, Reader};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::value::types::{Builtin, Identity};
use crate::value::types::{Descriptor, ExtensionType, ExtensionValue, Kind as TypeKind, TypeParams};
use crate::value::{Bucket, DataType, SqlType, Value};

/// A linear referencing type as a kind of type.
#[derive(Debug)]
pub struct LrType {
    kind: LrKind,
}

/// The types, in the order of `ALL`.
static TYPES: [LrType; KINDS] = [
    LrType { kind: LrKind::Lrm },
    LrType { kind: LrKind::LinearElement },
    LrType { kind: LrKind::LrFeature },
    LrType { kind: LrKind::LrCurve },
    LrType { kind: LrKind::LrDirectedEdge },
    LrType { kind: LrKind::PositionExp },
    LrType { kind: LrKind::LrMeasure },
    LrType { kind: LrKind::StartValue },
    LrType { kind: LrKind::DistanceExp },
    LrType { kind: LrKind::Referent },
    LrType { kind: LrKind::LatOffsetExp },
    LrType { kind: LrKind::VerOffsetExp },
    LrType { kind: LrKind::VectorOffsetExp },
];

/// The types as kinds of type.
static REFS: [&dyn SqlType; KINDS] = [
    &TYPES[0], &TYPES[1], &TYPES[2], &TYPES[3], &TYPES[4], &TYPES[5], &TYPES[6], &TYPES[7], &TYPES[8], &TYPES[9], &TYPES[10], &TYPES[11],
    &TYPES[12],
];

/// The types as a type holds them.
static KIND_OF: [TypeKind; KINDS] =
    [&REFS[0], &REFS[1], &REFS[2], &REFS[3], &REFS[4], &REFS[5], &REFS[6], &REFS[7], &REFS[8], &REFS[9], &REFS[10], &REFS[11], &REFS[12]];

/// The kinds of type, in the order of `ALL`, as the type registry holds
/// them.
pub fn kinds() -> &'static [TypeKind] {
    &KIND_OF
}

/// The kind of type of `kind`.
fn kind_of(kind: LrKind) -> TypeKind {
    let [first, ..] = KIND_OF;
    let at = ALL.iter().position(|k| *k == kind).unwrap_or_default();
    KIND_OF.get(at).copied().unwrap_or(first)
}

/// The data type of `kind`.
pub fn data_type_of(kind: LrKind) -> DataType {
    DataType::Extension(ExtensionType { kind: kind_of(kind), params: TypeParams::default() })
}

/// The linear referencing type of the data type `t`, if it is one.
pub fn of_data_type(t: &DataType) -> Option<LrKind> {
    let DataType::Extension(e) = t else { return None };
    if let Identity::Builtin(Builtin::LinearReferencing(kind)) = e.kind.identity() { Some(kind) } else { None }
}

/// The stored form of `v`, if it is a value of a linear referencing type.
pub fn payload(v: &Value) -> Option<&[u8]> {
    let Value::Extension(e) = v else { return None };
    matches!(e.kind.identity(), Identity::Builtin(Builtin::LinearReferencing(_))).then_some(e.bytes.as_ref())
}

/// The most specific type of `v`, a value of a linear referencing type.
pub fn kind_of_value(v: &Value) -> Option<LrKind> {
    LrKind::of_code(*payload(v)?.get(1)?)
}

/// `v` as a value of its most specific type.
///
/// # Errors
///
/// SQLCODE -900 of a value nested past its depth limit.
pub fn to_value(v: &LrValue) -> Result<Value> {
    let bytes = v.encode()?;
    let kind: &'static dyn SqlType = *kind_of(v.kind());
    Ok(Value::Extension(ExtensionValue { kind, bytes: Arc::from(bytes) }))
}

/// The value `v` holds, a value of a linear referencing type.
///
/// # Errors
///
/// SQLCODE -301 if it is none; -916 of bytes `encode` did not write.
pub fn of_value(v: &Value) -> Result<LrValue> {
    let bytes = payload(v).ok_or_else(|| SqlError::new(Code::Data, "[DESIGN] expected a linear referencing value"))?;
    LrValue::decode(bytes)
}

/// SQLCODE -900, as no key is of `t`.
fn unkeyed(t: &DataType) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[DESIGN] no key is of {t}: the linear referencing types declare no ordering"))
}

impl LrType {
    /// Checks that `v` is a value of this type or of a subtype of it
    /// [ISO/IEC 9075-2:2023 §9.2 SR3].
    fn fits(&self, v: &Value) -> Result<()> {
        let kind = kind_of_value(v)
            .ok_or_else(|| SqlError::new(Code::Data, format!("[DESIGN] {v} is not a value of {}", self.kind.sql_name())))?;
        if kind.is_subtype_of(self.kind) {
            return Ok(());
        }
        Err(SqlError::new(
            Code::Data,
            format!("[ISO/IEC 9075-2:2023 §9.2 SR3] a value of {} is not a value of {}", kind.sql_name(), self.kind.sql_name()),
        )
        .with_state(SqlState::SPATIAL_ELEMENT_IS_NOT_A_VALID_TYPE))
    }

    /// The value of the stored form `bytes`, checked to be of this type.
    /// The bytes are decoded to check them and kept as they are.
    fn stored(&self, bytes: &[u8]) -> Option<Value> {
        let own = LrValue::decode(bytes).ok()?.kind();
        let kind: &'static dyn SqlType = *kind_of(own);
        own.is_subtype_of(self.kind).then(|| Value::Extension(ExtensionValue { kind, bytes: Arc::from(bytes) }))
    }
}

impl SqlType for LrType {
    fn name(&self) -> &str {
        self.kind.type_name()
    }

    fn identity(&self) -> Identity<'_> {
        Identity::Builtin(Builtin::LinearReferencing(self.kind))
    }

    fn written(&self, _: &DataType) -> String {
        self.kind.type_name().to_owned()
    }

    /// A value of `other` is assigned to a site of this type if it is
    /// this type or a subtype of it.
    fn comparable(&self, other: &DataType) -> bool {
        of_data_type(other).is_some_and(|k| k.is_subtype_of(self.kind))
    }

    fn compare(&self, a: &Value, b: &Value) -> Option<Ordering> {
        Some(payload(a)?.cmp(payload(b)?))
    }

    fn bucket(&self, v: &Value) -> Option<Bucket> {
        Some(Bucket::Extension(payload(v)?.into()))
    }

    fn assign(&self, v: Value, _: &DataType, _: &str) -> Result<Value> {
        if v.is_null() {
            return Ok(v);
        }
        if let Some(text) = text_of(&v)? {
            return self.cast(Value::Char(text.into()), &data_type_of(self.kind));
        }
        self.fits(&v)?;
        Ok(v)
    }

    /// A character string is stored in it as its constructor of one
    /// CHARACTER LARGE OBJECT reads it [§15.1.2 Description 2 and its
    /// peers].
    fn assigns_text(&self) -> bool {
        true
    }

    /// A character string casts to the value of its well-known text or
    /// GML representation; a value of this type or a subtype to itself.
    fn cast(&self, v: Value, _: &DataType) -> Result<Value> {
        if v.is_null() {
            return Ok(v);
        }
        if let Some(text) = text_of(&v)? {
            return to_value(&super::read_text(&text, self.kind)?);
        }
        self.fits(&v)?;
        Ok(v)
    }

    fn ordered(&self) -> bool {
        false
    }

    fn literal(&self, v: &Value) -> String {
        let text = self.text(v);
        format!("CAST('{}' AS {})", text.replace('\'', "''"), self.kind.type_name())
    }

    /// Its well-known text, of any length: a CAST cuts it to its target.
    /// A value whose text cannot be written, which no stored value is,
    /// shows why.
    fn text(&self, v: &Value) -> String {
        of_value(v).and_then(|lr| super::super::wkt::shown(&lr)).unwrap_or_else(|e| e.described())
    }

    fn position(&self, _: &Value) -> Option<f64> {
        None
    }

    fn descriptor(&self, _: &DataType) -> Descriptor {
        Descriptor::of(self.kind.type_name())
    }

    fn put_value(&self, v: &Value, out: &mut Vec<u8>) {
        out.put_bytes(payload(v).unwrap_or_default());
    }

    fn value(&self, r: &mut Reader<'_>) -> Result<Value> {
        let raw = r.bytes()?;
        self.stored(raw).ok_or_else(|| r.corrupt(&format!("an invalid {} value", self.kind.sql_name())))
    }

    fn put_params(&self, _: &DataType, _: &mut Vec<u8>) {}

    fn params(&self, _: &mut Reader<'_>) -> Result<DataType> {
        Ok(data_type_of(self.kind))
    }

    fn record_width(&self, _: &DataType) -> Option<usize> {
        None
    }

    fn encode_record(&self, v: &Value, _: &DataType) -> Result<Vec<u8>> {
        self.fits(v)?;
        Ok(payload(v).unwrap_or_default().to_vec())
    }

    fn decode_record(&self, field: &[u8], _: &DataType) -> Option<Value> {
        self.stored(field)
    }

    fn encode_key(&self, _: &Value, t: &DataType, _: &mut Vec<u8>) -> Result<()> {
        Err(unkeyed(t))
    }

    fn decode_key(&self, _: &mut &[u8], t: &DataType) -> Result<Value> {
        Err(unkeyed(t))
    }

    fn anchor(&self, v: &Value, _: &DataType) -> Option<(Value, bool)> {
        self.fits(v).ok().map(|()| (v.clone(), true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spatial::lr::LrMeasure;

    /// A measure of `v` as a value.
    fn measure(v: f64) -> Value {
        to_value(&LrValue::LrMeasure(LrMeasure::new(v))).unwrap()
    }

    /// Verifies: [ISO/IEC 9075-2:2023 §9.2 SR3] a value is assigned and
    /// cast to its own type and from its text; the null value to any; a
    /// value of another linear referencing type, or of none, raises 2FF08
    /// or SQLCODE -301.
    #[test]
    fn assigning_and_casting_check_the_type() {
        let (lrm, m) = (&TYPES[0], &TYPES[6]);
        let t = data_type_of(LrKind::LrMeasure);
        assert!(m.assign(Value::Null, &t, "M").unwrap().is_null());
        assert!(m.cast(Value::Null, &t).unwrap().is_null());
        assert_eq!(payload(&m.assign(measure(1.0_f64), &t, "M").unwrap()), payload(&measure(1.0_f64)));
        assert_eq!(payload(&m.assign(Value::Char("MEASURE 2".into()), &t, "M").unwrap()), payload(&measure(2.0_f64)));
        let wrong = lrm.assign(measure(1.0_f64), &data_type_of(LrKind::Lrm), "L").unwrap_err();
        assert_eq!(wrong.state, Some(SqlState::SPATIAL_ELEMENT_IS_NOT_A_VALID_TYPE));
        assert_eq!(m.cast(Value::Approx(1.0_f64), &t).unwrap_err().code, Code::Data);
        assert!(m.encode_record(&Value::Approx(1.0_f64), &t).is_err());
    }

    /// Verifies: [DESIGN] a value whose text is longer than ST_MaxLRAsText
    /// shows its whole text. Regression test: it showed as the empty
    /// string.
    #[test]
    fn a_long_text_is_shown() {
        let units = "u".repeat(crate::spatial::lr::MAX_TEXT);
        let long = to_value(&LrValue::LrMeasure(LrMeasure { measure: 1.0_f64, units: Some(units.clone()) })).unwrap();
        assert_eq!(TYPES[6].text(&long), format!("MEASURE 1 {units}"));
    }

    /// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §15] the types
    /// declare no ordering. No key is of them (SQLCODE -900) and they have
    /// no position. The bytes compare and bucket where the engine keeps
    /// them. A literal is a cast of the text. A value anchors as itself.
    #[test]
    fn values_are_unordered_and_unkeyed() {
        let m = &TYPES[6];
        let t = data_type_of(LrKind::LrMeasure);
        let (one, two) = (measure(1.0_f64), measure(2.0_f64));
        assert!(!m.ordered());
        assert_eq!(m.compare(&one, &one), Some(Ordering::Equal));
        assert_eq!(m.compare(&one, &Value::Null), None);
        assert!(m.bucket(&one).is_some() && m.bucket(&Value::Null).is_none());
        assert_ne!(m.bucket(&one), m.bucket(&two));
        assert_eq!(m.literal(&one), "CAST('MEASURE 1' AS ST_LRMEASURE)");
        assert_eq!(m.position(&one), None);
        assert_eq!(m.encode_key(&one, &t, &mut Vec::new()).unwrap_err().code, Code::Unsupported);
        assert_eq!(m.decode_key(&mut &[0_u8][..], &t).unwrap_err().code, Code::Unsupported);
        assert!(m.anchor(&one, &t).is_some_and(|(v, exact)| exact && payload(&v) == payload(&one)));
        assert!(TYPES[0].anchor(&one, &t).is_none());
    }
}
