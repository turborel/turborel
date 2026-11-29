//! The byte keys of spilled rows. Two keys are the same bytes exactly when
//! the operator would find them equal (`spill.rs`).

use crate::value::{Bucket, Decimal, NormKey, Value};

/// The key of buckets `key`. Two keys are the same bytes exactly when the
/// buckets are.
pub fn bucket_key(key: &[Bucket]) -> Vec<u8> {
    let mut out = Vec::new();
    for b in key {
        match b {
            Bucket::Char(s) => text(&mut out, CHAR_BUCKET, s),
            Bucket::Number(bits) => {
                out.push(NUMBER_BUCKET);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            Bucket::Bool(b) => {
                out.push(BOOL_BUCKET);
                out.push(u8::from(*b));
            }
            Bucket::Instant(utc) => {
                out.push(INSTANT_BUCKET);
                out.extend_from_slice(&utc.to_le_bytes());
            }
            Bucket::Span(units) => {
                out.push(SPAN_BUCKET);
                out.extend_from_slice(&units.to_le_bytes());
            }
            Bucket::Binary(held) => {
                out.push(BINARY_BUCKET);
                out.extend_from_slice(&u64::try_from(held.len()).unwrap_or(u64::MAX).to_le_bytes());
                out.extend_from_slice(held);
            }
            Bucket::Extension(bytes) => {
                out.push(EXTENSION_BUCKET);
                out.extend_from_slice(&u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_le_bytes());
                out.extend_from_slice(bytes);
            }
            Bucket::Composite(parts) => {
                out.push(COMPOSITE_BUCKET);
                out.extend_from_slice(&u64::try_from(parts.len()).unwrap_or(u64::MAX).to_le_bytes());
                out.extend_from_slice(&bucket_key(parts));
            }
            Bucket::Bag(sum) => {
                out.push(BAG_BUCKET);
                out.extend_from_slice(&sum.to_le_bytes());
            }
            Bucket::Null => out.push(NULL_BUCKET),
        }
    }
    out
}

// The tags of the buckets in a key of buckets (`bucket_key`).

/// The tag of a character string's bucket, then its length and text.
const CHAR_BUCKET: u8 = 0;
/// The tag of a number's bucket, then its bits.
const NUMBER_BUCKET: u8 = 1;
/// The tag of a value of a type beyond the standard, then its length and
/// bytes.
const EXTENSION_BUCKET: u8 = 2;
/// The tag of a binary string's bucket, then its length and octets.
const BINARY_BUCKET: u8 = 3;
/// The tag of a datetime's bucket, then its instant.
const INSTANT_BUCKET: u8 = 4;
/// The tag of an interval's bucket, then its units.
const SPAN_BUCKET: u8 = 5;
/// The tag of a truth value's bucket.
const BOOL_BUCKET: u8 = 6;
/// The tag of an array's or a row's bucket, then its parts' count and
/// their keys, each of which ends where it says.
const COMPOSITE_BUCKET: u8 = 7;
/// The tag of the null value's bucket, of a key on which a null matches a
/// null.
const NULL_BUCKET: u8 = 8;
/// The tag of a multiset's bucket, then its elements' hashes summed.
const BAG_BUCKET: u8 = 9;

/// The tags of a normalized key's values (`norm_key`).
const NULL_TAG: u8 = 0;
const CHAR_TAG: u8 = 1;
const EXACT_TAG: u8 = 2;
const APPROX_TAG: u8 = 3;
const EXTENSION_TAG: u8 = 4;
const BITS_TAG: u8 = 5;
const INSTANT_TAG: u8 = 6;
const SPAN_TAG: u8 = 7;
/// The tag of an exact number that is an integer within 64 bits. Its key
/// is the tag and those 8 bytes, a fixed width, not its units and scale.
const INTEGER_TAG: u8 = 8;
/// The tag of a truth value, then its byte.
const BOOL_TAG: u8 = 9;
/// The tag of a DECFLOAT number, then its key (`DecFloat::put_key`).
const DECFLOAT_TAG: u8 = 10;
/// The tag of an array or a row, then its parts' count and their keys.
const COMPOSITE_TAG: u8 = 11;
/// The tag of a large object, then its identity's key
/// (`LobIdentity::put_key`).
const LOB_TAG: u8 = 12;
/// The tag of a multiset, then its elements' count and their keys, each
/// after its length, in the order of their bytes. So any order of the
/// elements gives one key.
const BAG_TAG: u8 = 13;
/// [ISO/IEC 9075-2:2023 §8.2 GR10] The tag of a value of the JSON type,
/// then its comparison key after its length.
const JSON_TAG: u8 = 14;

/// Appends the normalized key of `v`, a value of a type beyond the
/// standard or an XML value, as `NormKey::Extension` holds it. That is its
/// kind's name, then its bytes after their count.
fn put_norm_named(v: &Value, out: &mut Vec<u8>) {
    let (name, bytes) = if let Value::Extension(e) = v {
        (e.kind.name(), e.bytes.to_vec())
    } else if let Value::Xml(x) = v {
        (crate::value::types::XML_NAME, x.octets())
    } else {
        return;
    };
    text(out, EXTENSION_TAG, name);
    out.extend_from_slice(&u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_le_bytes());
    out.extend_from_slice(&bytes);
}

/// Appends `v`'s normalized key to `out`. These are the bytes `norm_key`
/// gives of `v.norm()`, made without making it.
pub fn put_norm(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.push(NULL_TAG),
        Value::Char(s) => put_norm_text(s, out),
        Value::Exact(d) => put_norm_exact(d.units, d.scale, out),
        Value::Approx(f) => put_norm_approx(*f, out),
        Value::DecFloat(d) => {
            out.push(DECFLOAT_TAG);
            d.put_key(out);
        }
        Value::Binary(b) => {
            out.push(BITS_TAG);
            b.put_key(out);
        }
        Value::Lob(l) => {
            out.push(LOB_TAG);
            crate::value::lob::LobIdentity(l.clone()).put_key(out);
        }
        Value::Bool(b) => {
            out.push(BOOL_TAG);
            out.push(u8::from(*b));
        }
        Value::Datetime(d) => {
            out.push(INSTANT_TAG);
            out.extend_from_slice(&d.utc.to_le_bytes());
        }
        Value::Interval(i) => {
            out.push(SPAN_TAG);
            out.extend_from_slice(&i.units.to_le_bytes());
        }
        Value::Extension(_) | Value::Xml(_) => put_norm_named(v, out),
        Value::Array(parts) | Value::Row(parts) => {
            out.push(COMPOSITE_TAG);
            out.extend_from_slice(&u64::try_from(parts.len()).unwrap_or(u64::MAX).to_le_bytes());
            parts.iter().for_each(|p| put_norm(p, out));
        }
        Value::Structured(st) => put_norm_structured(st, out),
        Value::Reference(r) => {
            out.push(BITS_TAG);
            r.put_key(out);
        }
        Value::Multiset(parts) => {
            let keys = parts.iter().map(norm_key_of).collect();
            put_bag(keys, out);
        }
        Value::Json(j) => put_json(&j.key().unwrap_or_else(|_| j.bytes().to_vec()), out),
    }
}

/// The normalized key of `v` alone.
fn norm_key_of(v: &Value) -> Vec<u8> {
    let mut key = Vec::new();
    put_norm(v, &mut key);
    key
}

/// Appends the normalized key of the value of a structured type `st`. A
/// value ordered by MAP keys as its comparison key. Any other keys as a
/// row of its type's name and its attributes (RULES.md D81).
fn put_norm_structured(st: &crate::value::types::Structured, out: &mut Vec<u8>) {
    if let Some(k) = &st.key {
        put_norm(k, out);
    } else {
        out.push(COMPOSITE_TAG);
        out.extend_from_slice(&u64::try_from(st.attributes.len().saturating_add(1)).unwrap_or(u64::MAX).to_le_bytes());
        put_norm_text(&st.of.to_string(), out);
        st.attributes.iter().for_each(|p| put_norm(p, out));
    }
}

/// Appends a multiset's key of its elements' `keys`. It is `BAG_TAG`, their
/// count, then each after its length, sorted, so the key is the same in
/// any order of the elements.
fn put_bag(mut keys: Vec<Vec<u8>>, out: &mut Vec<u8>) {
    keys.sort_unstable();
    out.push(BAG_TAG);
    out.extend_from_slice(&u64::try_from(keys.len()).unwrap_or(u64::MAX).to_le_bytes());
    for key in keys {
        out.extend_from_slice(&u64::try_from(key.len()).unwrap_or(u64::MAX).to_le_bytes());
        out.extend_from_slice(&key);
    }
}

/// Appends the normalized key of the character string `s`, as `put_norm`
/// writes it of the value. Its trailing spaces are left out, because
/// strings compare padded [X3.135-1986 §5.11 GR5].
pub fn put_norm_text(s: &str, out: &mut Vec<u8>) {
    text(out, CHAR_TAG, s.trim_end_matches(' '));
}

/// Appends the normalized key of the approximate number `f`, as
/// `put_norm` writes it of the value. -0 is written as 0, because they
/// compare equal.
pub fn put_norm_approx(f: f64, out: &mut Vec<u8>) {
    out.push(APPROX_TAG);
    out.extend_from_slice(&(if f == 0.0 { 0f64.to_bits() } else { f.to_bits() }).to_le_bytes());
}

/// Appends the normalized key of the exact number of `units` at `scale`,
/// as `put_norm` writes it of the value, so an exact number held as an
/// integer keys as its value does.
pub fn put_norm_exact(units: i128, scale: u32, out: &mut Vec<u8>) {
    let (units, scale) = Decimal::new(units, scale).normalized();
    put_exact(units, scale, out);
}

/// Appends the key of the normalized exact number of `units` at `scale`.
/// An integer within 64 bits is written as those 8 bytes, any other as its
/// units and scale. Each value has one normalized form, so one key.
fn put_exact(units: i128, scale: u32, out: &mut Vec<u8>) {
    if let (0, Ok(integer)) = (scale, i64::try_from(units)) {
        out.push(INTEGER_TAG);
        out.extend_from_slice(&integer.to_le_bytes());
        return;
    }
    out.push(EXACT_TAG);
    out.extend_from_slice(&units.to_le_bytes());
    out.extend_from_slice(&scale.to_le_bytes());
}

/// The key of `values`. These are the bytes `norm_key` gives of their
/// normalized values, made without making them.
pub fn norm_row(values: &[Value]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len().saturating_mul(NORM_BYTES));
    for v in values {
        put_norm(v, &mut out);
    }
    out
}

/// The bytes `norm_row` makes room for of each value. Most values' keys
/// are a tag and 16 bytes or fewer.
const NORM_BYTES: usize = 24;

/// Appends a JSON value's comparison key `key`, after its tag and length.
fn put_json(key: &[u8], out: &mut Vec<u8>) {
    out.push(JSON_TAG);
    out.extend_from_slice(&u64::try_from(key.len()).unwrap_or(u64::MAX).to_le_bytes());
    out.extend_from_slice(key);
}

/// The key of normalized values `key`. Two keys are the same bytes exactly
/// when the values are identical (`Value::norm`).
pub fn norm_key(key: &[NormKey]) -> Vec<u8> {
    let mut out = Vec::new();
    for k in key {
        match k {
            NormKey::Null => out.push(NULL_TAG),
            NormKey::Char(s) => text(&mut out, CHAR_TAG, s),
            NormKey::Exact(units, scale) => put_exact(*units, *scale, &mut out),
            NormKey::Approx(bits) => {
                out.push(APPROX_TAG);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            NormKey::DecFloat(d) => {
                out.push(DECFLOAT_TAG);
                d.put_key(&mut out);
            }
            NormKey::Binary(b) => {
                out.push(BITS_TAG);
                b.put_key(&mut out);
            }
            NormKey::Lob(l) => {
                out.push(LOB_TAG);
                l.put_key(&mut out);
            }
            NormKey::Bool(b) => {
                out.push(BOOL_TAG);
                out.push(u8::from(*b));
            }
            NormKey::Instant(utc) => {
                out.push(INSTANT_TAG);
                out.extend_from_slice(&utc.to_le_bytes());
            }
            NormKey::Span(units) => {
                out.push(SPAN_TAG);
                out.extend_from_slice(&units.to_le_bytes());
            }
            NormKey::Extension(held) => {
                let (name, bytes) = &**held;
                text(&mut out, EXTENSION_TAG, name);
                out.extend_from_slice(&u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_le_bytes());
                out.extend_from_slice(bytes);
            }
            NormKey::Composite(parts) => {
                out.push(COMPOSITE_TAG);
                out.extend_from_slice(&u64::try_from(parts.len()).unwrap_or(u64::MAX).to_le_bytes());
                out.extend_from_slice(&norm_key(parts));
            }
            NormKey::Json(json) => put_json(json, &mut out),
            NormKey::Bag(bag) => put_bag(bag.keys().iter().map(|part| norm_key(std::slice::from_ref(part))).collect(), &mut out),
        }
    }
    out
}

/// Appends `tag`, `s`'s length and `s`.
fn text(out: &mut Vec<u8>, tag: u8, s: &str) {
    out.push(tag);
    out.extend_from_slice(&u64::try_from(s.len()).unwrap_or(u64::MAX).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
mod tests;
