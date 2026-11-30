//! [ISO/IEC 9075:1992 §6.1] CHARACTER VARYING(length), CHAR VARYING and
//! VARCHAR, a character string of variable length, at most `length`
//! characters, kept as assigned, trailing spaces and all. It compares as
//! CHARACTER does, the shorter string padded with spaces [§8.2 GR3a], so
//! its values are `Value::Char`, as CHARACTER's are.
//!
//! Its record bytes are its UTF-8, as it is. Its key is not padded to the
//! length, which may be long. The key is the UTF-8 without its trailing
//! spaces, in chunks of `CHUNK` bytes, the last padded with spaces. Each
//! chunk is followed by a marker of what follows it. The marker is `END`,
//! or else says whether the rest, once its spaces are passed over, begins
//! below a space (`LESS`) or above one (`GREATER`).
//!
//! So the keys order as the strings compare padded with spaces. A chunk
//! orders by its bytes, and equal chunks by what follows them, against
//! more spaces. Strings equal so have one key. No key begins another,
//! since each ends at its first `END`. A key reads back as the string
//! without its trailing spaces, which is equal to it, so a value is read
//! from its row, never from its key.
//!
//! ```text
//! key: { chunk of CHUNK bytes | LESS (1) | GREATER (3) }... chunk | END (2)
//! ```

use std::cmp::Ordering;

use super::character::{chars, count, cut, octets_of, put_units, read_units, string, unwarned, written_as};
use super::{Descriptor, SqlType, malformed, take};
use crate::bytes::{Put, Reader};
use crate::error::{Code, Result, SqlError, SqlState, fail_with};
use crate::value::cast::{approximate_literal, uncastable};
use crate::value::comparison::compare_octets;
use crate::value::{Bucket, CharString, CharUnits, DataType, Value, assignment_rule, unassignable};

/// The kind of CHARACTER VARYING(length).
#[derive(Debug)]
pub struct Varying;

/// The one value of it.
pub static VARYING: Varying = Varying;

/// Bytes of the string in each chunk of a key.
const CHUNK: usize = 8;
/// A key's marker, that the rest begins below a space.
const LESS: u8 = 1;
/// A key's marker, that the key ends.
const END: u8 = 2;
/// A key's marker, that the rest begins above a space.
const GREATER: u8 = 3;
/// The byte of a space, U+0020, in UTF-8. No other character's UTF-8
/// holds it.
const SPACE: u8 = b' ';

/// The maximum length of `t`, a variable-length character string type,
/// and what it counts.
fn length_of(t: &DataType) -> (u32, CharUnits) {
    if let DataType::Varying { length, units } = t { (*length, *units) } else { (0, CharUnits::Characters) }
}

/// A value not of a column of `t`'s type.
fn mismatch(v: &Value, t: &DataType) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] {v} is not a value of a column of type {t}"))
}

/// `text` as a value of `t`, if it is no longer [§6.10 GR6a ii, GR6b iii 2].
///
/// # Errors
///
/// SQLSTATE 22001 if it is [§6.10 GR6a iii, GR6b iii 3].
fn within(text: String, t: &DataType) -> Result<Value> {
    let (length, units) = length_of(t);
    if u32::try_from(units.count(&text)).is_ok_and(|n| n <= length) {
        return Ok(Value::Char(text.into()));
    }
    fail_with(
        Code::Data,
        SqlState::STRING_DATA_RIGHT_TRUNCATION,
        format!("[ISO/IEC 9075:1992 §6.10 GR6a iii, GR6b iii 3] '{text}' is longer than {t}"),
    )
}

/// Appends the key of the string `bytes` are, without its trailing spaces,
/// to `out`, as the module's documentation says.
fn encode(bytes: &[u8], out: &mut Vec<u8>) {
    // `next` is where the first byte not a space at or after a chunk's end
    // is. It is found once for each run of spaces, so the key is made in
    // linear time.
    let (mut at, mut next) = (0_usize, 0_usize);
    loop {
        let end = at.saturating_add(CHUNK).min(bytes.len());
        out.extend_from_slice(bytes.get(at..end).unwrap_or_default());
        out.resize(out.len().saturating_add(CHUNK.saturating_sub(end.saturating_sub(at))), SPACE);
        if next < end {
            let after = bytes.get(end..).unwrap_or_default();
            next = end.saturating_add(after.iter().position(|&b| b != SPACE).unwrap_or(after.len()));
        }
        match bytes.get(next) {
            // Once the string is trimmed, nothing is left.
            None => {
                out.push(END);
                return;
            }
            Some(&b) => out.push(if b < SPACE { LESS } else { GREATER }),
        }
        at = end;
    }
}

/// The string whose key begins `rest`, without its trailing spaces.
fn decode(rest: &mut &[u8]) -> Result<CharString> {
    let mut bytes = Vec::new();
    loop {
        bytes.extend_from_slice(take(rest, CHUNK)?);
        match take(rest, 1)? {
            [END] => break,
            [LESS | GREATER] => {}
            _ => return Err(malformed()),
        }
    }
    let kept = bytes.iter().rposition(|&b| b != SPACE).map_or(0, |at| at.saturating_add(1));
    bytes.truncate(kept);
    CharString::from_utf8(&bytes).ok_or_else(malformed)
}

impl SqlType for Varying {
    fn name(&self) -> &'static str {
        "CHARACTER VARYING"
    }

    fn written(&self, t: &DataType) -> String {
        let (length, units) = length_of(t);
        written_as("CHARACTER VARYING", length, units)
    }

    /// [X3.135-1986 §4.2] Character strings are comparable, of fixed or
    /// variable length.
    fn comparable(&self, other: &DataType) -> bool {
        other.is_character()
    }

    /// [ISO/IEC 9075:1992 §8.2 GR3a] After padding the shorter with spaces.
    fn compare(&self, a: &Value, b: &Value) -> Option<Ordering> {
        Some(compare_octets(chars(a)?.as_bytes(), chars(b)?.as_bytes()))
    }

    /// A string without its trailing spaces.
    fn bucket(&self, v: &Value) -> Option<Bucket> {
        Some(Bucket::Char(string(v)?.trim_end_matches(' ').to_owned()))
    }

    /// [ISO/IEC 9075:1992 §9.2 GR3d, GR3e] Kept as it is, if no longer
    /// than the maximum length, else without trailing spaces beyond it. A
    /// length in octets counts octets [ISO/IEC 9075-2:2023 §6.1 SR16b].
    fn assign(&self, v: Value, t: &DataType, rule: &str) -> Result<Value> {
        let Value::Char(s) = v else { return unassignable(&v, t, rule) };
        let (length, units) = length_of(t);
        let (count, most) = (count(units, &s), usize::try_from(length).unwrap_or(usize::MAX));
        if count <= most {
            return Ok(Value::Char(s));
        }
        let kept = units.prefix(&s, most);
        if s.get(kept.len()..).unwrap_or_default().chars().all(|c| c == ' ') {
            return Ok(Value::Char(kept.into()));
        }
        let unit = if units == CharUnits::Octets { "octets" } else { "characters" };
        fail_with(
            Code::Data,
            SqlState::STRING_DATA_RIGHT_TRUNCATION,
            format!("[{}] a value of {count} {unit}, not spaces beyond {most}, does not fit {t}", assignment_rule(rule, "§9.2 GR3e ii")),
        )
    }

    /// [ISO/IEC 9075:1992 §6.10 GR6] As `cast_warned`, with its warning not
    /// raised.
    fn cast(&self, v: Value, t: &DataType) -> Result<Value> {
        self.cast_warned(v, t).map(|(cast, _)| cast)
    }

    /// [ISO/IEC 9075:1992 §6.10 GR6] A number gives its shortest literal, if
    /// no longer than the maximum length \[GR6a, GR6b\]. A string is cut to
    /// it, with the warning string data, right truncation if a character
    /// cut is not a space \[GR6c\]. No binary string is cast [ISO/IEC
    /// 9075-2:2023 §6.13 SR7]. A value beyond the standard gives its text,
    /// as a string.
    fn cast_warned(&self, v: Value, t: &DataType) -> Result<(Value, Option<SqlState>)> {
        let (length, units) = length_of(t);
        let cut_to = |s: &str| {
            let (kept, warning) = cut(s, length, units);
            (Value::Char(kept), warning)
        };
        match v {
            Value::Null => Ok((Value::Null, None)),
            Value::Exact(d) => within(d.to_string(), t).map(unwarned),
            Value::Approx(x) => within(approximate_literal(x), t).map(unwarned),
            // [ISO/IEC 9075-2:2023 §6.13 GR12c] its literal (IV110).
            Value::DecFloat(d) => within(d.to_string(), t).map(unwarned),
            Value::Char(s) => Ok(cut_to(&s)),
            // [ISO/IEC 9075-2:2023 §6.13 SR7] No binary string, collection,
            // row, structured value, reference or JSON value is cast. A large
            // object is read as a string before it gets here (`value::cast::cast_warned`).
            // [ISO/IEC 9075-14:2006 draft §6.5 SR3] Nor is an XML value,
            // whose text XMLSERIALIZE makes.
            Value::Binary(_)
            | Value::Lob(_)
            | Value::Array(_)
            | Value::Multiset(_)
            | Value::Structured(_)
            | Value::Reference(_)
            | Value::Json(_)
            | Value::Row(_)
            | Value::Xml(_) => uncastable(&v, t).map(unwarned),
            Value::Bool(b) => super::boolean_text(b, t).map(unwarned),
            // [GR6e] Its literal's string, as it shows.
            Value::Datetime(d) => super::datetime::as_string(&d, length, false).map(unwarned),
            Value::Interval(i) => super::datetime::fitted(i.to_string(), length, false).map(unwarned),
            Value::Extension(ref e) => Ok(cut_to(&e.kind.text(&v))),
        }
    }

    fn literal(&self, v: &Value) -> String {
        string(v).map_or_else(|| v.to_string(), |s| format!("'{}'", s.replace('\'', "''")))
    }

    fn text(&self, v: &Value) -> String {
        v.to_string()
    }

    fn position(&self, _: &Value) -> Option<f64> {
        None
    }

    /// Its collation is SQL_TEXT's. A character takes four octets, the most
    /// UTF-8 takes.
    fn descriptor(&self, t: &DataType) -> Descriptor {
        let (length, units) = length_of(t);
        Descriptor {
            length: Some(u64::from(length)),
            octets: Some(u64::try_from(octets_of(length, units)).unwrap_or(u64::MAX)),
            collated: true,
            ..Descriptor::of(self.name())
        }
    }

    fn put_value(&self, v: &Value, out: &mut Vec<u8>) {
        out.put_str(string(v).unwrap_or_default());
    }

    fn value(&self, r: &mut Reader<'_>) -> Result<Value> {
        Ok(Value::Char(r.str()?.into()))
    }

    fn put_params(&self, t: &DataType, out: &mut Vec<u8>) {
        let (length, units) = length_of(t);
        out.put_u32(length);
        put_units(units, out);
    }

    fn params(&self, r: &mut Reader<'_>) -> Result<DataType> {
        Ok(DataType::Varying { length: r.u32()?, units: read_units(r)? })
    }

    /// Of variable length.
    fn record_width(&self, _: &DataType) -> Option<usize> {
        None
    }

    /// As it is, trailing spaces and all.
    fn encode_record(&self, v: &Value, t: &DataType) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode_record_into(v, t, &mut out)?;
        Ok(out)
    }

    fn encode_record_into(&self, v: &Value, t: &DataType, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(chars(v).ok_or_else(|| mismatch(v, t))?.as_bytes());
        Ok(())
    }

    fn decode_record(&self, field: &[u8], _: &DataType) -> Option<Value> {
        CharString::from_utf8(field).map(Value::Char)
    }

    fn encode_key(&self, v: &Value, t: &DataType, out: &mut Vec<u8>) -> Result<()> {
        encode(chars(v).ok_or_else(|| mismatch(v, t))?.unpadded(), out);
        Ok(())
    }

    fn decode_key(&self, rest: &mut &[u8], _: &DataType) -> Result<Value> {
        decode(rest).map(Value::Char)
    }

    /// Itself, since a string of any length has a key.
    fn anchor(&self, v: &Value, _: &DataType) -> Option<(Value, bool)> {
        string(v).map(|_| (v.clone(), true))
    }
}
