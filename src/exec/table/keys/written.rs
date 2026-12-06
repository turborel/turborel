//! \[DESIGN\] (RULES.md D1226) The keys of a table's groups written to a
//! spill and read back as they were, lane by lane. That is whether the
//! lane is grouped unpadded, its nulls, and its values of its type, each
//! value's bits as it holds them, a null's place too, so a lane read back
//! is the lane written. The keys' rows (RULES.md D3900) are made again of
//! the lanes read, so the format is that of keys held a lane a column. A lane of texts writes their whole length, each one's
//! length, and their octets in one run, so it is read back into one
//! buffer of that length (RULES.md D1255). A lane of values writes each
//! with `codec::put_value` and its key's bytes. Of a large object, an XML
//! value, a value of a type beyond the standard, or one that holds
//! others, it writes nothing, as what keeps such a value apart, or the
//! types it is read by, are not the spill's, and the table's groups stay
//! where they are.

use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::value::codec::{put_value, value};
use crate::value::datetime::Moment;
use crate::value::{Datetime, Value};

use super::lane::NO_DATETIME;
use super::{Chunks, Data, Keys, Lane};

/// The tags of a lane's types, as written.
const UNSET: u8 = 0;
const INTS: u8 = 1;
const FLOATS: u8 = 2;
const DATETIMES: u8 = 3;
const BOOLS: u8 = 4;
const TEXTS: u8 = 5;
const VALUES: u8 = 6;

/// Whether `value` is written by its bytes alone, read back the same.
pub(in crate::exec::table) fn written_alone(value: &Value) -> bool {
    match value {
        Value::Null
        | Value::Char(_)
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Binary(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Reference(_)
        | Value::Json(_) => true,
        Value::Lob(_)
        | Value::Xml(_)
        | Value::Extension(_)
        | Value::Array(_)
        | Value::Multiset(_)
        | Value::Row(_)
        | Value::Structured(_) => false,
    }
}

/// Appends `d`, every field of it.
fn put_datetime(out: &mut Vec<u8>, d: &Datetime) {
    out.put_u8(match d.moment {
        Moment::Date => 0,
        Moment::Time => 1,
        Moment::Timestamp => 2,
    });
    out.put_u64(d.utc.cast_unsigned());
    out.put_u32(u32::from(d.zone.cast_unsigned()));
    out.put_u8(u8::from(d.zoned));
    out.put_u8(d.precision);
}

/// Reads a datetime `put_datetime` wrote.
fn datetime(reader: &mut Reader<'_>) -> Result<Datetime> {
    let moment = match reader.u8()? {
        0 => Moment::Date,
        1 => Moment::Time,
        2 => Moment::Timestamp,
        tag => return Err(reader.corrupt(&format!("no datetime's fields have tag {tag}"))),
    };
    let utc = reader.u64()?.cast_signed();
    let zone = u16::try_from(reader.u32()?).map_err(|_| reader.corrupt("a time zone past 16 bits"))?.cast_signed();
    let (zoned, precision) = (reader.u8()? != 0, reader.u8()?);
    Ok(Datetime { moment, utc, zone, zoned, precision })
}

/// The value at `g` of `items`, or what a missing one reads as.
fn at<T: Copy>(items: &[T], g: usize, missing: T) -> T {
    items.get(g).copied().unwrap_or(missing)
}

impl Keys {
    /// Appends the `lane`th lane's groups at `places`, and returns whether
    /// it could write them.
    fn put_lane(&self, lane: usize, places: &[u32], out: &mut Vec<u8>) -> bool {
        let Some(held) = self.lanes.get(lane) else { return false };
        let groups = || places.iter().map(|&i| crate::storage::mask::index(i));
        let word = |g: usize| if self.rows.is_null(g, lane) { 0 } else { self.rows.words_at(g, held.at).first().copied().unwrap_or(0) };
        out.put_u8(u8::from(held.unpadded));
        groups().for_each(|g| out.put_u8(u8::from(self.rows.is_null(g, lane))));
        match &held.data {
            Data::Unset => out.put_u8(UNSET),
            Data::Ints { scale } => {
                out.put_u8(INTS);
                out.put_u32(*scale);
                groups().for_each(|g| out.put_u64(word(g)));
            }
            Data::Floats(numbers) => {
                out.put_u8(FLOATS);
                groups().for_each(|g| out.put_u64(at(numbers, g, 0.0_f64).to_bits()));
            }
            Data::Datetimes(datetimes) => {
                out.put_u8(DATETIMES);
                groups().for_each(|g| put_datetime(out, &at(datetimes, g, NO_DATETIME)));
            }
            Data::Bools => {
                out.put_u8(BOOLS);
                groups().for_each(|g| out.put_u8(u8::from(word(g) != 0)));
            }
            Data::Texts(texts) => {
                out.put_u8(TEXTS);
                out.put_u64(u64::try_from(texts.held_at(places)).unwrap_or(u64::MAX));
                groups().for_each(|g| out.put_u32(u32::try_from(texts.get(g).map_or(0, str::len)).unwrap_or(u32::MAX)));
                groups().for_each(|g| out.extend_from_slice(texts.get(g).unwrap_or("").as_bytes()));
            }
            Data::Values { values, keys, ends } => {
                out.put_u8(VALUES);
                for g in groups() {
                    let Some(v) = values.get(g).filter(|v| written_alone(v)) else { return false };
                    put_value(out, v);
                    out.put_bytes(text_at_bytes(keys, ends, g));
                }
            }
        }
        true
    }
}

/// A lane read back, its nulls and the words of its integers or truth
/// values, before the keys' rows are made of it.
struct Read {
    lane: Lane,
    nulls: Vec<bool>,
    words: Vec<u64>,
}

/// Reads a lane of `len` groups `put_lane` wrote.
fn read_lane(reader: &mut Reader<'_>, len: usize) -> Result<Read> {
    let unpadded = reader.u8()? != 0;
    let nulls = (0..len).map(|_| reader.u8().map(|b| b != 0)).collect::<Result<Vec<_>>>()?;
    let mut words = Vec::new();
    let data = match reader.u8()? {
        UNSET => Data::Unset,
        INTS => {
            let scale = reader.u32()?;
            words = (0..len).map(|_| reader.u64()).collect::<Result<_>>()?;
            Data::Ints { scale }
        }
        FLOATS => Data::Floats((0..len).map(|_| reader.u64().map(f64::from_bits)).collect::<Result<_>>()?),
        DATETIMES => Data::Datetimes((0..len).map(|_| datetime(reader)).collect::<Result<_>>()?),
        BOOLS => {
            words = (0..len).map(|_| reader.u8().map(u64::from)).collect::<Result<_>>()?;
            Data::Bools
        }
        TEXTS => Data::Texts(texts(reader, len)?),
        VALUES => {
            let (mut values, mut keys, mut ends) = (Vec::with_capacity(len), Vec::new(), Vec::with_capacity(len));
            for _ in 0..len {
                values.push(value(reader)?);
                keys.extend_from_slice(reader.bytes()?);
                ends.push(keys.len());
            }
            Data::Values { values, keys, ends }
        }
        tag => return Err(reader.corrupt(&format!("no lane of keys has tag {tag}"))),
    };
    let nulled = nulls.contains(&true);
    let mut lane = Lane { unpadded, data, nulled, ..Lane::default() };
    lane.heap = lane.held();
    Ok(Read { lane, nulls, words })
}

/// \[DESIGN\] (RULES.md D1255) Reads the texts of `len` groups as
/// `put_groups` wrote them. That is their whole length, each one's length, then
/// their octets in one run. They are put in one chunk made with that
/// whole length, so a lane read back holds no room its texts do not
/// fill, and no text is copied twice.
fn texts(reader: &mut Reader<'_>, len: usize) -> Result<Chunks> {
    let whole = usize::try_from(reader.u64()?).map_err(|_| reader.corrupt("texts longer than memory tells"))?;
    let lens = (0..len).map(|_| reader.u32().map(crate::storage::mask::index)).collect::<Result<Vec<_>>>()?;
    let run = std::str::from_utf8(reader.take(whole)?).map_err(|_| reader.corrupt("a lane's texts are not UTF-8"))?;
    let mut chunks = Chunks::with_room(whole);
    chunks.reserve(len);
    let mut from = 0_usize;
    for octets in lens {
        let to = from.saturating_add(octets);
        let text = run.get(from..to).ok_or_else(|| reader.corrupt("a text ends outside its lane's texts"))?;
        if !chunks.push(text) {
            return Err(reader.corrupt("a text longer than a lane tells"));
        }
        from = to;
    }
    if from != whole {
        return Err(reader.corrupt("a lane's texts are longer than its groups' texts"));
    }
    Ok(chunks)
}

/// The bytes from the end before `g` to the `g`th end of `ends` in `keys`.
fn text_at_bytes<'k>(keys: &'k [u8], ends: &[usize], g: usize) -> &'k [u8] {
    let from = g.checked_sub(1).map_or(Some(0), |before| ends.get(before).copied());
    from.zip(ends.get(g)).and_then(|(from, &to)| keys.get(from..to)).unwrap_or(&[])
}

impl Keys {
    /// Appends the keys of the groups at `places`, lane by lane, and returns
    /// whether every lane could write them.
    pub(in crate::exec) fn put_groups(&self, places: &[u32], out: &mut Vec<u8>) -> bool {
        out.put_u32(u32::try_from(self.lanes.len()).unwrap_or(u32::MAX));
        (0..self.lanes.len()).all(|lane| self.put_lane(lane, places, out))
    }

    /// Reads the keys of `len` groups `put_groups` wrote, their rows made
    /// of the lanes read.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the bytes are not keys so written.
    pub(in crate::exec) fn read(reader: &mut Reader<'_>, len: usize) -> Result<Keys> {
        let width = crate::storage::mask::index(reader.u32()?);
        let read = (0..width).map(|_| read_lane(reader, len)).collect::<Result<Vec<_>>>()?;
        let mut keys = Keys::new(width);
        let mut lanes = Vec::with_capacity(width);
        let mut loose = Vec::with_capacity(width);
        for Read { lane, nulls, words } in read {
            lanes.push(lane);
            loose.push((nulls, words));
        }
        keys.lanes = lanes;
        keys.reformed();
        keys.rows.grown(len);
        for (lane, (nulls, words)) in loose.iter().enumerate() {
            let Some(held) = keys.lanes.get(lane) else { continue };
            let (at, count) = (held.at, held.form().words());
            for g in 0..len {
                if nulls.get(g).copied().unwrap_or(false) {
                    keys.rows.set_null(g, lane);
                    continue;
                }
                let row = words.get(g).map_or_else(
                    || {
                        let mut derived = [0_u64; 3];
                        held.derived(g, &mut derived);
                        derived
                    },
                    |&word| [word, 0, 0],
                );
                for (n, &word) in row.iter().enumerate().take(count) {
                    keys.rows.set(g, at.saturating_add(n), word);
                }
            }
        }
        Ok(keys)
    }
}

// Unit tests that every lane is read back as written (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
