//! \[DESIGN\] The record format of the built-in engine (RULES.md D31). A
//! record is a row's bytes, laid out by its columns' types. It is the same
//! on every platform, and every field is little-endian.
//!
//! ```text
//! record:  header u8 | null bitmap | fixed part | ends | variable bytes
//! header:  0, this format (a version's stamps come before the record,
//!          `rows/version.rs`)
//! bitmap:  a bit per column, set if NULL, column 0 the lowest of byte 0
//! fixed:   for each column whose type has a width in a record
//!          (`SqlType::record_width`) of at most `IN_PLACE_MOST` bytes, in
//!          column order, its bytes as its type writes them: an exact
//!          number's units at the column's scale (i64, or i128 for a
//!          column of more than 18 digits), an approximate number's
//!          IEEE-754 bits, a datetime's instant in UTC (i64, a zone i16
//!          after it if zoned), an interval's units (i128), a BINARY
//!          string's octets, a dense VECTOR's version and elements; zeros
//!          for NULL
//! ends:    for each column of varying width, and each of a fixed width
//!          past `IN_PLACE_MOST`, in column order, u32: where its bytes
//!          end, counted from the start of the variable bytes; the top bit
//!          set if the column is kept out of line
//! variable: each such column's bytes as its type writes them, a
//!          CHARACTER string's UTF-8 without trailing spaces, a VARCHAR's
//!          as it is; or, for a column kept out of line, a reference:
//!          where the value is (u64, the layout's to interpret) and its
//!          length in bytes (u32)
//! ```
//!
//! Every column is found from the format alone, without decoding the
//! others. A CHARACTER string is stored without its trailing spaces and
//! padded again on read [X3.135-1986 §8.7 GR7b], so short values in long
//! columns take only their own bytes.
//!
//! A long value is kept out of line, so that rows stay short and several
//! fit in a page (RULES.md D31). Every value of varying width longer than
//! a threshold goes out of line. Then the longest others go until the
//! record fits the most a row may take. The layout decides where values out
//! of line are kept. It stores and fetches them through closures given to
//! `encode_spilling` and the `_with` decoders.
//!
//! A column whose type is of one width wider than `IN_PLACE_MOST`, as a
//! VECTOR of hundreds of dimensions or a long BINARY string, is placed as
//! one of varying width (RULES.md D1608). Its bytes are the same, but it
//! may go out of line, so no column fixed in place makes a row longer than
//! a row may take on its own. A narrower one stays in the fixed part, read
//! at its offset as before.

use std::borrow::Cow;

use listed::fetched;

use super::fixed_width;
use crate::error::{Code, Result, SqlError};
use crate::storage::Row;
use crate::value::{DataType, Value};

mod image;
mod inline;
mod listed;
mod patched;

/// The record's header byte as this code writes it.
const HEADER: u8 = 0;
/// Bytes of the header, and of an end.
const HEADER_BYTES: usize = 1;
const END_BYTES: usize = 4;
/// The bit of an end marking its column as kept out of line.
const OUTSIDE: u32 = 1 << 31;
/// Bytes of a reference, which say where the value is and how long.
const REFERENCE: usize = 12;
/// Bits in a byte of the null bitmap.
const BITS: usize = 8;

/// \[DESIGN\] (RULES.md D1608) The most bytes a column takes in the fixed
/// part. A column of one width wider is placed with those of varying width,
/// so that it may go out of line. It is half of 942, the most a record may
/// take in a leaf of the smallest page (`MIN_PAGE_SIZE`, 4096 bytes) under
/// the default checksum and no encodings (`Spill::most`). That is a leaf
/// entry of (4096 - 16 - 44 - 2 * 68) / 4 - 8 bytes, its page's trailer,
/// data header and node headers and the entry's overhead taken off
/// (`Tree::max_entry`), less the row id's 8 and the version's 17. Half, so
/// a column in place leaves a row as much room again for its other
/// columns, their own fields and the references of those out of line, on
/// every page size.
pub const IN_PLACE_MOST: usize = 471;

/// Of each column of a row, the bytes of its value of varying width, as
/// its kind encodes them, if it has one: measured, then written.
type Encoded = Vec<Option<Vec<u8>>>;

/// Where a column is in a record.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// At this offset in the fixed part, of this width, as its type's kind
    /// says (`SqlType::record_width`).
    Fixed(usize, usize),
    /// The `n`-th column of varying width.
    Variable(usize),
}

/// \[DESIGN\] The layout of the records of one table's columns.
#[derive(Debug, Clone)]
pub struct RecordFormat {
    types: Vec<DataType>,
    places: Vec<Place>,
    /// Bytes of the null bitmap.
    bitmap: usize,
    /// Bytes of the fixed part.
    fixed: usize,
    /// Columns of varying width, each with an end.
    variable_columns: usize,
}

/// A value kept out of line, as its record refers to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reference {
    /// Its column.
    pub column: usize,
    /// Where the layout keeps it.
    pub at: u64,
    /// Its length in bytes.
    pub length: usize,
}

/// \[DESIGN\] When values go out of line (RULES.md D31).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spill {
    /// A value of varying width whose record bytes are longer than this
    /// goes out of line.
    pub threshold: usize,
    /// The most bytes a record may take. The longest values left go out of
    /// line until it fits.
    pub most: usize,
}

/// A column's field in a record.
enum Field<'a> {
    Null,
    /// Its bytes, in the record.
    Inline(&'a [u8]),
    Outside(Reference),
}

fn corrupt(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] a stored row is malformed: {why}"))
}

/// The fetch of a format with nothing out of line. It refuses.
pub(in crate::engine) fn not_fetched(reference: Reference) -> Result<Vec<u8>> {
    Err(SqlError::new(Code::Api, format!("[DESIGN] column {} is kept out of line: read it through its layout", reference.column)))
}

impl RecordFormat {
    /// Its columns.
    pub fn columns(&self) -> usize {
        self.types.len()
    }

    /// Its columns' types, in order.
    pub fn types(&self) -> &[DataType] {
        &self.types
    }

    /// The format for columns of `types`, in order. A column of one width
    /// no wider than `IN_PLACE_MOST` is placed in the fixed part, and every
    /// other with the columns of varying width (RULES.md D1608).
    pub fn new(types: &[DataType]) -> RecordFormat {
        let mut fixed = 0_usize;
        let mut variable = 0_usize;
        let places = types
            .iter()
            .map(|t| {
                if let Some(width) = fixed_width(t).filter(|&w| w <= IN_PLACE_MOST) {
                    let place = Place::Fixed(fixed, width);
                    fixed = fixed.saturating_add(width);
                    return place;
                }
                let place = Place::Variable(variable);
                variable = variable.saturating_add(1);
                place
            })
            .collect();
        RecordFormat { types: types.to_vec(), places, bitmap: types.len().div_ceil(BITS), fixed, variable_columns: variable }
    }

    /// Where the fixed part, the ends and the variable bytes begin.
    fn fixed_at(&self) -> usize {
        HEADER_BYTES.saturating_add(self.bitmap)
    }
    fn ends_at(&self) -> usize {
        self.fixed_at().saturating_add(self.fixed)
    }
    fn variable_at(&self) -> usize {
        self.ends_at().saturating_add(self.variable_columns.saturating_mul(END_BYTES))
    }

    /// Appends the record of `row` to `out`, every value in line.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `row` does not have a value of its column's type, or
    /// NULL, for every column.
    pub fn encode(&self, row: &Row, out: &mut Vec<u8>) -> Result<()> {
        self.encode_in_line(row, None, out).map(|_| ())
    }

    /// Appends the record of `row` to `out`, the values `spill` says kept
    /// out of line by `store`, which is given each one's column and bytes
    /// and returns where it keeps them.
    ///
    /// # Errors
    ///
    /// As `encode`; SQLCODE -900 if the record is longer than `spill.most`
    /// even with every long value out of line; `store`'s errors.
    pub fn encode_spilling(
        &self,
        row: &Row,
        spill: Spill,
        out: &mut Vec<u8>,
        mut store: impl FnMut(usize, &[u8]) -> Result<u64>,
    ) -> Result<()> {
        if self.encode_in_line(row, Some(spill), out)? {
            return Ok(());
        }
        let (outside, encoded) = self.choose(row, spill)?;
        self.encode_as((row, encoded), &outside, out, &mut store)
    }

    fn check_len(&self, row: &Row) -> Result<()> {
        if row.len() == self.types.len() {
            return Ok(());
        }
        Err(SqlError::new(Code::Api, format!("[DESIGN] a row of {} values for a table of {} columns", row.len(), self.types.len())))
    }

    /// Which columns of `row` go out of line. Those longer than the
    /// threshold go, then the longest others until the record fits. Each
    /// value of varying width is measured by the bytes its record holds, as
    /// its type writes them. Those bytes are returned too, kept for the
    /// record, so no value is encoded twice.
    fn choose(&self, row: &Row, spill: Spill) -> Result<(Vec<bool>, Encoded)> {
        self.check_len(row)?;
        let mut encoded = Vec::with_capacity(row.len());
        for (value, (data_type, place)) in row.iter().zip(self.types.iter().zip(&self.places)) {
            encoded.push(match (place, value.is_null()) {
                (Place::Variable(_), false) => Some(encode_value(value, data_type)?),
                (Place::Variable(_), true) | (Place::Fixed(..), _) => None,
            });
        }
        let lengths: Vec<Option<usize>> = encoded.iter().map(|bytes| bytes.as_ref().map(Vec::len)).collect();
        let mut outside: Vec<bool> = lengths.iter().map(|l| l.is_some_and(|l| l > spill.threshold)).collect();
        let size = |marks: &[bool]| {
            lengths.iter().zip(marks).fold(self.variable_at(), |n, (length, &out)| {
                let bytes = length.map_or(0, |l| if out { REFERENCE } else { l });
                n.saturating_add(bytes)
            })
        };
        while size(&outside) > spill.most {
            // Only a value longer than its reference shortens the record.
            let longest = lengths
                .iter()
                .zip(&outside)
                .enumerate()
                .filter(|(_, (length, out))| !**out && length.is_some_and(|l| l > REFERENCE))
                .max_by_key(|(_, (length, _))| **length)
                .map(|(i, _)| i);
            let Some(slot) = longest.and_then(|i| outside.get_mut(i)) else {
                return Err(SqlError::new(
                    Code::Unsupported,
                    format!(
                        "[DESIGN] a row of {} bytes is longer than the {} a row may take, even with its long values out of line",
                        size(&outside),
                        spill.most
                    ),
                ));
            };
            *slot = true;
        }
        Ok((outside, encoded))
    }

    /// Appends the record of `row`, with the columns `outside` marks kept by
    /// `store`. Of its values of varying width, those `encoded` holds are
    /// taken as encoded already (`choose`). The record is written into `out`
    /// in place, the fixed part sized at once and the values of varying
    /// width after it, not built apart and copied. On failure `out` is as it
    /// was.
    fn encode_as(
        &self,
        (row, mut encoded): (&Row, Encoded),
        outside: &[bool],
        out: &mut Vec<u8>,
        store: &mut impl FnMut(usize, &[u8]) -> Result<u64>,
    ) -> Result<()> {
        self.check_len(row)?;
        let base = out.len();
        // Room for the whole record at once, its values of varying width
        // measured if they were, so `out` does not grow as they are written.
        let measured = encoded.iter().flatten().fold(0_usize, |sum, bytes| sum.saturating_add(bytes.len()));
        out.reserve(self.variable_at().saturating_add(measured));
        out.resize(base.saturating_add(self.variable_at()), 0);
        if let Some(header) = out.get_mut(base) {
            *header = HEADER;
        }
        let mut written = Ok(());
        for (i, (value, (data_type, &place))) in row.iter().zip(self.types.iter().zip(&self.places)).enumerate() {
            let bytes = match encoded.get_mut(i).and_then(Option::take) {
                Some(bytes) => Ok(Some(bytes)),
                None => (!value.is_null()).then(|| encode_value(value, data_type)).transpose(),
            };
            let column = (i, place, outside.get(i).copied().unwrap_or_default());
            written = bytes.and_then(|bytes| self.put_column(column, bytes.as_deref(), (out, base), store));
            if written.is_err() {
                out.truncate(base);
                break;
            }
        }
        written
    }

    /// Writes column `i`'s `bytes`, its value's, at `place` of the record
    /// that begins at `base` of `out`, or its null bit for none; kept out
    /// of line by `store` if `outside`.
    fn put_column(
        &self,
        (i, place, outside): (usize, Place, bool),
        bytes: Option<&[u8]>,
        (out, base): (&mut Vec<u8>, usize),
        store: &mut impl FnMut(usize, &[u8]) -> Result<u64>,
    ) -> Result<()> {
        let mut flag = 0;
        match (bytes, place, outside) {
            (None, ..) => {
                let (at, mask) = null_bit(i);
                if let Some(byte) = out.get_mut(base.saturating_add(at)) {
                    *byte |= mask;
                }
            }
            (Some(bytes), Place::Fixed(at, _), _) => {
                put(out.get_mut(base..).unwrap_or_default(), self.fixed_at().saturating_add(at), bytes);
            }
            (Some(bytes), Place::Variable(_), false) => out.extend_from_slice(bytes),
            (Some(bytes), Place::Variable(_), true) => {
                let length = reference_length(bytes.len())?;
                out.extend_from_slice(&store(i, bytes)?.to_le_bytes());
                out.extend_from_slice(&length.to_le_bytes());
                flag = OUTSIDE;
            }
        }
        if let Place::Variable(n) = place {
            self.put_end((out, base), n, flag)?;
        }
        Ok(())
    }

    /// Writes the end of the `n`-th column of varying width, whose bytes
    /// were just written, of the record that begins at `base` of `out`,
    /// marked with `flag`.
    fn put_end(&self, (out, base): (&mut Vec<u8>, usize), n: usize, flag: u32) -> Result<()> {
        let variable = out.len().saturating_sub(base.saturating_add(self.variable_at()));
        let end = u32::try_from(variable)
            .ok()
            .filter(|&e| e < OUTSIDE)
            .ok_or_else(|| SqlError::new(Code::Unsupported, "[DESIGN] a row's values of varying width take 2 GiB or more".to_owned()))?;
        let at = self.ends_at().saturating_add(n.saturating_mul(END_BYTES));
        put(out.get_mut(base..).unwrap_or_default(), at, &(end | flag).to_le_bytes());
        Ok(())
    }

    /// The row a record holds, with nothing out of line.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `bytes` are not a record of this format; SQLCODE
    /// -910 if a value is out of line.
    pub fn decode(&self, bytes: &[u8]) -> Result<Row> {
        self.decode_with(bytes, &mut not_fetched)
    }

    /// The row a record holds, values out of line got by `fetch`.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `bytes` are not a record of this format, or a value
    /// fetched is not as long as its reference says; `fetch`'s errors.
    pub fn decode_with(&self, bytes: &[u8], fetch: &mut impl FnMut(Reference) -> Result<Vec<u8>>) -> Result<Row> {
        self.decode_some(bytes, None, fetch)
    }

    /// The row a record holds, with only `columns` decoded and the others
    /// NULL, as `TableStorage::scan` allows (RULES.md D31).
    ///
    /// # Errors
    ///
    /// As `decode`.
    pub fn decode_columns(&self, bytes: &[u8], columns: &[usize]) -> Result<Row> {
        self.decode_columns_with(bytes, columns, &mut not_fetched)
    }

    /// As `decode_columns`, values out of line got by `fetch`. Only those
    /// of `columns` are fetched.
    ///
    /// # Errors
    ///
    /// As `decode_with`.
    pub fn decode_columns_with(
        &self,
        bytes: &[u8],
        columns: &[usize],
        fetch: &mut impl FnMut(Reference) -> Result<Vec<u8>>,
    ) -> Result<Row> {
        self.decode_some(bytes, Some(columns), fetch)
    }

    /// The row a record holds, with `columns` decoded, or all, and the others
    /// NULL. The row is sized once. A row is decoded for every one read, and
    /// a vector collected through `Result` would grow from a few values by
    /// doubling. Each column of `columns` is decoded once, where it is named,
    /// and one that is not a column of the record is passed over (RULES.md
    /// D751).
    fn decode_some(&self, bytes: &[u8], columns: Option<&[usize]>, fetch: &mut impl FnMut(Reference) -> Result<Vec<u8>>) -> Result<Row> {
        self.check(bytes)?;
        let Some(columns) = columns else {
            let mut row = Vec::with_capacity(self.types.len());
            for i in 0..self.types.len() {
                row.push(self.value_in(bytes, i, fetch)?);
            }
            return Ok(row);
        };
        let mut row = vec![Value::Null; self.types.len()];
        for &i in columns {
            // Named again, a column already decoded is not; a null one is
            // found null again at once.
            if let Some(slot) = row.get_mut(i).filter(|slot| slot.is_null()) {
                *slot = self.value_in(bytes, i, fetch)?;
            }
        }
        Ok(row)
    }

    /// Column `i` of a record, decoding nothing else.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `bytes` are not a record of this format, or `i` is
    /// not one of its columns; SQLCODE -910 if the value is out of line.
    pub fn column(&self, bytes: &[u8], i: usize) -> Result<Value> {
        self.column_with(bytes, i, &mut not_fetched)
    }

    /// Column `i` of a record, got by `fetch` if it is out of line.
    ///
    /// # Errors
    ///
    /// As `decode_with`.
    pub fn column_with(&self, bytes: &[u8], i: usize, fetch: &mut impl FnMut(Reference) -> Result<Vec<u8>>) -> Result<Value> {
        let data_type = self.types.get(i).ok_or_else(|| corrupt(&format!("it has no column {i}")))?;
        let Some(field) = self.bytes_with(bytes, i, fetch)? else { return Ok(Value::Null) };
        decode_value(&field, data_type).ok_or_else(|| corrupt(&format!("column {i} is not a value of its type")))
    }

    /// The bytes of column `i` of a record as its type writes them, got by
    /// `fetch` if it is out of line; none if it is null.
    ///
    /// # Errors
    ///
    /// As `decode_with`.
    pub fn bytes_with<'a>(
        &self,
        bytes: &'a [u8],
        i: usize,
        fetch: &mut impl FnMut(Reference) -> Result<Vec<u8>>,
    ) -> Result<Option<Cow<'a, [u8]>>> {
        match self.field(bytes, i)? {
            Field::Null => Ok(None),
            Field::Inline(field) => Ok(Some(Cow::Borrowed(field))),
            Field::Outside(reference) => Ok(Some(Cow::Owned(fetched(reference, fetch)?))),
        }
    }

    /// Whether column `i` of a record is read from the record alone, as it
    /// is null or not kept out of line.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `bytes` are not a record of this format.
    pub fn inline(&self, bytes: &[u8], i: usize) -> Result<bool> {
        Ok(match self.field(bytes, i)? {
            Field::Null | Field::Inline(_) => true,
            Field::Outside(_) => false,
        })
    }

    /// The values a record keeps out of line.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `bytes` are not a record of this format.
    pub fn outside(&self, bytes: &[u8]) -> Result<Vec<Reference>> {
        let mut found = Vec::new();
        for (i, place) in self.places.iter().enumerate() {
            if let (Place::Variable(_), Field::Outside(reference)) = (place, self.field(bytes, i)?) {
                found.push(reference);
            }
        }
        Ok(found)
    }

    /// Column `i`'s field in a record.
    fn field<'a>(&self, bytes: &'a [u8], i: usize) -> Result<Field<'a>> {
        self.check(bytes)?;
        self.field_in(bytes, i)
    }

    /// Whether `bytes` are of this format and long enough for its fixed
    /// part and its ends. It is checked once for a record, not for each
    /// column.
    fn check(&self, bytes: &[u8]) -> Result<()> {
        if bytes.first() != Some(&HEADER) || bytes.len() < self.variable_at() {
            return Err(corrupt("it is too short or of another format"));
        }
        Ok(())
    }

    /// Column `i`'s field in a record already checked (`check`).
    fn field_in<'a>(&self, bytes: &'a [u8], i: usize) -> Result<Field<'a>> {
        let place = self.places.get(i).copied().ok_or_else(|| corrupt(&format!("it has no column {i}")))?;
        let (null_at, mask) = null_bit(i);
        if bytes.get(null_at).copied().unwrap_or_default() & mask != 0 {
            return Ok(Field::Null);
        }
        let outside = || corrupt(&format!("column {i} lies outside it"));
        match place {
            Place::Fixed(at, width) => {
                let from = self.fixed_at().saturating_add(at);
                bytes.get(from..from.saturating_add(width)).map(Field::Inline).ok_or_else(outside)
            }
            Place::Variable(n) => match self.variable_field(bytes, n).ok_or_else(outside)? {
                (field, false) => Ok(Field::Inline(field)),
                (field, true) => reference(field, i).map(Field::Outside),
            },
        }
    }

    /// The bytes of the `n`-th column of varying width of a record, and
    /// whether they are a reference to a value out of line.
    fn variable_field<'a>(&self, bytes: &'a [u8], n: usize) -> Option<(&'a [u8], bool)> {
        let offset = |end: u32| usize::try_from(end & !OUTSIDE).ok();
        let begin = if n == 0 { 0 } else { offset(self.end_word(bytes, n.checked_sub(1)?)?)? };
        let end = self.end_word(bytes, n)?;
        let base = self.variable_at();
        Some((bytes.get(base.checked_add(begin)?..base.checked_add(offset(end)?)?)?, end & OUTSIDE != 0))
    }

    /// The end of the `n`-th column of varying width of `record` as it is
    /// stored, its `OUTSIDE` bit included. None if the record is too short
    /// to hold it.
    fn end_word(&self, record: &[u8], n: usize) -> Option<u32> {
        let at = self.ends_at().checked_add(n.checked_mul(END_BYTES)?)?;
        Some(u32::from_le_bytes(<[u8; END_BYTES]>::try_from(record.get(at..at.checked_add(END_BYTES)?)?).ok()?))
    }
}

/// The reference in `field`, column `column`'s.
fn reference(field: &[u8], column: usize) -> Result<Reference> {
    let malformed = || corrupt(&format!("column {column}'s reference to its value out of line is malformed"));
    let at = field.get(..8).and_then(|b| <[u8; 8]>::try_from(b).ok()).map(u64::from_le_bytes).ok_or_else(malformed)?;
    let length = field.get(8..REFERENCE).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes).ok_or_else(malformed)?;
    let length = usize::try_from(length).map_err(|_| malformed())?;
    if field.len() != REFERENCE {
        return Err(malformed());
    }
    Ok(Reference { column, at, length })
}

/// The length a reference holds of a value `len` bytes long. The value is
/// refused before it is stored if a `u32` cannot hold it, so a reference
/// never records a length cut short.
fn reference_length(len: usize) -> Result<u32> {
    u32::try_from(len)
        .map_err(|_| SqlError::new(Code::Unsupported, format!("[DESIGN] a value of {len} bytes is longer than a value out of line may be")))
}

/// Where column `i`'s null bit is. That is the byte's offset in the record,
/// and the bit within it.
fn null_bit(i: usize) -> (usize, u8) {
    (HEADER_BYTES.saturating_add(i.div_euclid(BITS)), 1 << i.rem_euclid(BITS))
}

/// Copies `bytes` into `record` at `at`; the record was sized for it.
fn put(record: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(slot) = record.get_mut(at..at.saturating_add(bytes.len())) {
        slot.copy_from_slice(bytes);
    }
}

/// The bytes of non-null `value` in a column of `data_type`, as its kind
/// encodes them.
fn encode_value(value: &Value, data_type: &DataType) -> Result<Vec<u8>> {
    data_type.encode_record(value)
}

/// The value `field` holds in a column of `data_type`, if it is one.
fn decode_value(field: &[u8], data_type: &DataType) -> Option<Value> {
    data_type.decode_record(field)
}

// Unit tests. Rows read back as written, any column alone, values out of
// line, and malformed records refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
