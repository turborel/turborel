//! \[DESIGN\] The column layout's chunks (RULES.md D31). A chunk holds the
//! values of one column of a frozen row group, a run of consecutive rows
//! to a page. Each value is as its type writes it in a record
//! (`SqlType::encode_record`), so every type, a plug-in's too, is kept.
//!
//! ```text
//! chunk:     kind u8 | count u32 | nulls, ceil(count / 8) bytes, a bit set
//!            for each null | values, as their encoding writes them
//!            (`encoded.rs`)
//! ```
//!
//! Integers are little-endian. Of the encodings that can hold a chunk's
//! values, the one that takes fewest bytes is chosen, and a chunk holds as
//! many values as its page does so encoded. A chunk not compressed is fixed
//! if its type has a width in a record and every value is written in it,
//! and varying if not.
//!
//! * `group` is a frozen row group. It holds its row ids, its chunks, the
//!   least and greatest value and nulls of each, and the pages they are on.
//! * `cache` keeps the headers of groups read recently.
//! * `scan` reads the rows of a group a reader asks for and leaves unread
//!   the chunks a condition cannot match.
//! * `judged` judges a scan's conjuncts of its own columns, and `prepared`
//!   opens each chunk once for the runs read of it.
//! * `bloom`, `imprints` and `sketch` are the summaries a scan skips by.
//! * `ahead` reads ahead the pages a scan of groups will read.
//! * `encoded`, `alp`, `fsst`, `runs`, `packed` and `texts` write and read
//!   the encodings, and `fields` holds a column's values as a group
//!   writes them.

pub mod ahead;
mod alp;
mod bloom;
pub mod cache;
mod encoded;
mod fields;
#[cfg(test)]
pub(crate) mod fixture;
mod fsst;
pub mod group;
pub mod imprints;
pub mod judged;
mod packed;
pub mod prepared;
mod runs;
pub mod scan;
pub mod sketch;
mod texts;

pub(crate) use encoded::{coded_name, kind_name};
pub use fields::Fields;
pub(crate) use packed::unpack_words;

use crate::error::{Code, Result, SqlError};
use crate::storage::Mask;
use crate::value::{CharUnits, DataType, Value};

use encoded::Body;
use fsst::{Symbols, Tables};

/// Bytes of a count, a width or an offset.
const WORD: usize = 4;
/// Bytes before the nulls, the kind and the count.
const HEADER: usize = 1 + WORD;
/// Bits of a byte of the null bitmap.
const BITS: usize = 8;

fn corrupt(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] a column chunk is malformed: {why}"))
}

fn too_large() -> SqlError {
    SqlError::new(Code::Unsupported, "[DESIGN] a column chunk would be too large")
}

/// The byte of a null bitmap that value `n`'s bit is in, and the bit.
fn bit_of(n: usize) -> (usize, u8) {
    (n.checked_div(BITS).unwrap_or(0), u8::try_from(n.checked_rem(BITS).unwrap_or(0)).unwrap_or(0))
}

/// Bytes of the null bitmap of `count` values.
fn nulls_len(count: usize) -> usize {
    count.div_ceil(BITS)
}

fn word(n: usize) -> Result<[u8; WORD]> {
    u32::try_from(n).map(u32::to_le_bytes).map_err(|_| too_large())
}

fn read_word(bytes: &[u8], at: usize) -> Result<usize> {
    let end = at.checked_add(WORD).ok_or_else(|| corrupt("it is too short"))?;
    let b = bytes.get(at..end).and_then(|b| <[u8; WORD]>::try_from(b).ok()).ok_or_else(|| corrupt("it is too short"))?;
    usize::try_from(u32::from_le_bytes(b)).map_err(|_| corrupt("a count is too large"))
}

/// A chunk, read in place.
pub struct Chunk<'a> {
    count: usize,
    nulls: &'a [u8],
    body: Body<'a>,
}

impl<'a> Chunk<'a> {
    /// The chunk `bytes` hold.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are not one.
    pub fn parse(bytes: &'a [u8]) -> Result<Chunk<'a>> {
        Chunk::parse_with(bytes, Tables::default())
    }

    /// \[DESIGN\] (RULES.md D1342) The chunk `bytes` hold, which `zone`
    /// describes. Texts coded by their group's table of symbols are read
    /// by the table the zone holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are not one, or its texts are coded by a
    /// table its group does not hold.
    pub fn parse_of(bytes: &'a [u8], zone: &'a group::Zone) -> Result<Chunk<'a>> {
        Chunk::parse_with(bytes, Tables { group: zone.table.as_ref(), own: None })
    }

    /// The chunk `bytes` hold, whose texts are coded by one of `tables`.
    /// That is its group's table, or its own with the bytes it takes, read
    /// of the same bytes before (`prepared.rs`).
    ///
    /// # Errors
    ///
    /// As `parse_of`.
    fn parse_with(bytes: &'a [u8], tables: Tables<'a>) -> Result<Chunk<'a>> {
        let kind = bytes.first().copied().ok_or_else(|| corrupt("it is empty"))?;
        let count = read_word(bytes, 1)?;
        let nulls_end = HEADER.checked_add(nulls_len(count)).ok_or_else(|| corrupt("its count is too large"))?;
        let nulls = bytes.get(HEADER..nulls_end).ok_or_else(|| corrupt("it is too short"))?;
        Ok(Chunk { count, nulls, body: encoded::body(kind, count, (bytes, nulls_end), tables)? })
    }

    /// Of texts coded by a table of symbols of the chunk's own, the table
    /// and the bytes it takes, to give when its bytes are parsed again.
    fn table(&self) -> Option<(Box<Symbols>, usize)> {
        match &self.body {
            Body::Fsst(coded) => coded.table(),
            Body::Fixed { .. }
            | Body::Varying { .. }
            | Body::Constant { .. }
            | Body::Frame { .. }
            | Body::Dictionary { .. }
            | Body::Runs(_)
            | Body::Alp(_) => None,
        }
    }

    /// How many values it holds.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether its `n`th value is null.
    fn is_null(&self, n: usize) -> bool {
        let (byte, bit) = bit_of(n);
        self.nulls.get(byte).is_some_and(|b| b & (1 << bit) != 0)
    }

    /// \[DESIGN\] Its values at positions `from` to `to`, each an exact
    /// number's units or an approximate number's bits, as integers pushed
    /// to `units`, and whether each is null to `nulls`
    /// (`encoded::Body::ints`). None if its encoding does not hold them.
    pub fn ints(&self, (from, to): (usize, usize), (units, nulls): (&mut Vec<i64>, &mut Mask)) -> Option<()> {
        self.ints_with((from, to), (units, nulls), (None, &crate::kernels::Portable))
    }

    /// As `ints`, of a dictionary whose entries as integers are `entries`
    /// if given, read once for the runs of a group (`prepared.rs`).
    fn ints_with(
        &self,
        (from, to): (usize, usize),
        (units, nulls): (&mut Vec<i64>, &mut Mask),
        entries: (Option<&[i64]>, &dyn crate::kernels::Kernels),
    ) -> Option<()> {
        if to > self.count || from > to {
            return None;
        }
        self.body.ints((from, to), units, entries)?;
        self.nulls_of((from, to), nulls);
        Some(())
    }

    /// \[DESIGN\] (RULES.md D354) Whether each of its values at positions
    /// `from` to `to` is null, its bitmap's bits added to `nulls` as they
    /// are, a word at a time (`Mask::append`). If no bit of the range's
    /// bytes is set, all are added unset at once.
    fn nulls_of(&self, (from, to): (usize, usize), nulls: &mut Mask) {
        let (first, last) = (bit_of(from).0, bit_of(to.saturating_add(BITS.saturating_sub(1))).0);
        let count = to.saturating_sub(from);
        if self.nulls.get(first..last).unwrap_or_default().iter().all(|&b| b == 0) {
            nulls.extend_unset(count);
            return;
        }
        nulls.append(&Mask::from_lsb_bytes(self.nulls, from, count));
    }

    /// \[DESIGN\] (RULES.md D354) Its values at positions `from` to `to`,
    /// truth values, each true one's bit added to `bits`, a null's unset,
    /// and whether each is null to `nulls` (`nulls_of`). None if a value
    /// not null is not a truth value as a record writes it.
    pub fn bools(&self, (from, to): (usize, usize), (bits, nulls): (&mut Mask, &mut Mask)) -> Option<()> {
        if to > self.count || from > to {
            return None;
        }
        for n in from..to {
            if self.is_null(n) {
                bits.push(false);
                continue;
            }
            let Some(Value::Bool(truth)) = DataType::Boolean.decode_record(self.body.whole_field(n)?) else { return None };
            bits.push(truth);
        }
        self.nulls_of((from, to), nulls);
        Some(())
    }

    /// \[DESIGN\] (RULES.md D1171) As `ints`, of runs or one value. Where
    /// each run among positions `from` to `to` ends, past `base`, is pushed
    /// to `ends` in the same reading (`encoded::Body::ints_ending`). Its
    /// runs are unpacked into `unpacked` (`runs::Unpacked`, RULES.md D1315).
    /// It returns whether its encoding keeps its values so, and nothing is
    /// pushed if not. None if the positions are not there.
    pub(super) fn ints_ending(
        &self,
        (from, to): (usize, usize),
        (units, nulls): (&mut Vec<i64>, &mut Mask),
        (ends, base): (&mut Vec<usize>, usize),
        unpacked: &mut runs::Unpacked,
    ) -> Option<bool> {
        if to > self.count || from > to {
            return None;
        }
        let ran = self.body.ints_ending((from, to), units, (ends, base), unpacked)?;
        if ran {
            self.nulls_of((from, to), nulls);
        }
        Some(ran)
    }

    /// \[DESIGN\] (RULES.md D1430) Of runs, or one value, with no null at
    /// positions `from` to `to`, the rows among them whose value `keeps`
    /// are pushed to `kept`, as their places past `base`
    /// (`Body::kept_ending`). It returns whether its encoding keeps its
    /// values so and none of them is null, and nothing is pushed if not.
    /// None if the positions are not there.
    pub(super) fn kept_of_runs(
        &self,
        (from, to): (usize, usize),
        keeps: &dyn Fn(i64) -> bool,
        (kept, base): (&mut Vec<u32>, u32),
        unpacked: &mut runs::Unpacked,
    ) -> Option<bool> {
        if to > self.count || from > to {
            return None;
        }
        let (first, last) = (bit_of(from).0, bit_of(to.saturating_add(BITS.saturating_sub(1))).0);
        if !self.nulls.get(first..last).unwrap_or_default().iter().all(|&b| b == 0) {
            return Some(false);
        }
        self.body.kept_ending((from, to), keeps, (kept, base), unpacked)
    }

    /// \[DESIGN\] (RULES.md D1340) Of runs, its values at `positions`,
    /// which ascend from `low` to `high`, pushed to `units`, and whether
    /// each is null to `nulls`. The runs they span are unpacked into
    /// `unpacked` where they are dense among them (`Runs::ints_at`). It
    /// returns whether its encoding keeps its values as runs, and nothing
    /// is pushed if not. None if the positions are not there.
    pub(super) fn ints_among(
        &self,
        positions: impl ExactSizeIterator<Item = usize> + Clone,
        (low, high): (usize, usize),
        (units, nulls): (&mut Vec<i64>, &mut Mask),
        unpacked: &mut runs::Unpacked,
    ) -> Option<bool> {
        let Body::Runs(runs) = &self.body else { return Some(false) };
        runs.ints_at(positions.clone(), (low, high), units, unpacked)?;
        positions.for_each(|p| nulls.push(self.is_null(p)));
        Some(true)
    }

    /// Its `n`th value, of type `t`.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is not there, or not one of `t`.
    pub fn value(&self, n: usize, t: &DataType) -> Result<Value> {
        if n >= self.count {
            return Err(corrupt("a value past its end is asked for"));
        }
        if self.is_null(n) {
            return Ok(Value::Null);
        }
        self.body.value(n, t)
    }
}

/// \[DESIGN\] Of a character string type, the characters a value of it is
/// padded to as it is read. A CHARACTER string is written without its
/// trailing spaces (`record.rs`) and padded to its length. A VARCHAR is
/// written as it is and padded to none. Any other type gives none, and so
/// does CHARACTER whose length is in octets, because each of its values is
/// padded to its own number of characters.
pub fn padding(t: &DataType) -> Option<Option<usize>> {
    match t {
        DataType::Character { length, units: CharUnits::Characters } => usize::try_from(*length).ok().map(Some),
        DataType::Varying { .. } => Some(None),
        DataType::Distinct(d) => padding(&d.source),
        DataType::Character { units: CharUnits::Octets, .. }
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
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => None,
    }
}

/// Pushes `s` to `text`, padded with spaces to `pad` characters if given
/// (`padding`). So a CHARACTER string written without its trailing spaces
/// is read with them [X3.135-1986 §8.7 GR7b] (`record.rs`).
pub fn padded(text: &mut String, s: &str, pad: Option<usize>) {
    text.push_str(s);
    if let Some(length) = pad {
        let count = if s.is_ascii() { s.len() } else { s.chars().count() };
        text.extend(std::iter::repeat_n(' ', length.saturating_sub(count)));
    }
}

// Unit tests of chunks read back as written, fixed and varying, with
// nulls, of how many values fit, of malformed chunks refused, and of each
// compressed encoding chosen and read back, one value at a time and as
// integers, texts or codes at once (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
