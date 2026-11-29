//! \[DESIGN\] How a column chunk's values are written (RULES.md D31). Of the
//! encodings that can hold them, the one that takes fewest bytes is chosen,
//! so a page holds more of them. Each follows the chunk's kind, count and
//! nulls.
//!
//! ```text
//! FIXED:       width u32 | count × width bytes, a null's zeroed
//! VARYING:     (count + 1) × u32, where each value begins and the last ends
//!              | the bytes
//! CONSTANT:    width u32 | the one value not null, if any
//! FRAME:       bits u8 | least i64 | count × bits, bit-packed, each value of
//!              8 bytes as a signed integer less the least, a null's zeroed
//!              (`packed.rs`)
//! RUNS:        runs of one value, of 8-byte fields as a frame's
//!              (`runs.rs`)
//! ALP:         approximate numbers as decimals, a frame of reference of
//!              each one's digits and exceptions (`alp.rs`)
//! FSST:        texts, each as codes of their group's table of their common
//!              substrings (`fsst.rs`)
//! DICTIONARY:  bits u8, its high bit set if the entries are in order as
//!              strings compare (`SORTED`) | entries u32 | (entries + 1) ×
//!              u32, where each entry begins and the last ends | the
//!              entries | count × bits, bit-packed, each value's entry, a
//!              null's 0
//! ```
//!
//! Integers are little-endian. Each value is as its type writes it in a
//! record, so every type is kept. Reading one encoded is as fast as reading
//! it plain, a value at a time. Frame of reference needs only that a field
//! be 8 bytes, since any 8 bytes are a signed integer.

mod dictionary;
mod lengths;
mod words;

use super::alp::{Alp, Factors, Trials};
use super::fields::Cells;
use super::fsst::{Coded, MARK, Table, Tables};
use super::packed::{bits_for, get, pack, packed_len};
use super::runs::{Runs, Unpacked, runs_len};
use super::{HEADER, WORD, corrupt, nulls_len, read_word, too_large, word};
use crate::error::Result;
use crate::hash::xxhash::Xxh3Map;
use crate::value::{DataType, Value};

pub(super) const FIXED: u8 = 1;
pub(super) const VARYING: u8 = 2;
pub(super) const CONSTANT: u8 = 3;
pub(super) const FRAME: u8 = 4;
pub(super) const DICTIONARY: u8 = 5;
pub(super) const RUNS: u8 = 6;
pub(super) const ALP: u8 = 7;
pub(super) const FSST: u8 = 8;
/// The bytes of a field frame of reference, or runs, take.
pub(super) const FRAMED: usize = 8;
/// The most entries of a dictionary, as many as a code of 16 bits names.
const MOST_ENTRIES: usize = 1 << 16;
/// The bits of a code of the most entries.
const MOST_CODE_BITS: u32 = 16;
/// The bit of a dictionary's bits byte set if its entries are in order
/// (RULES.md D512).
const SORTED: u8 = 0x80;

/// How a chunk's values are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Plan {
    Fixed(usize),
    Varying,
    Constant,
    /// Frame of reference, each value less the least in this many bits.
    Frame(i64, u32),
    /// A dictionary, each value's entry in a code of this many bits.
    Dictionary(u32),
    /// Runs of one value, each less the least in this many bits.
    Runs(i64, u32),
    /// Approximate numbers as decimals of a pair of factors, each one's
    /// digits less the least in this many bits.
    Alp(Factors, i64, u32),
    /// Texts as codes of the sizer's table of symbols.
    Fsst,
}

/// The bytes the values of a chunk take, in each encoding that can hold
/// them, kept as values are added.
pub(super) struct Sizer<'f> {
    count: usize,
    compress: bool,
    /// The width of the type's fields, while every one is of it.
    width: Option<usize>,
    varying: usize,
    /// The first value not null, and whether every one since is it.
    first: Option<&'f [u8]>,
    same: bool,
    /// The least and greatest values of 8 bytes, while every one is so.
    range: Option<(i64, i64)>,
    /// The runs of values alike among them, and the last value.
    runs: usize,
    last: Option<i64>,
    framed: bool,
    entries: Xxh3Map<&'f [u8], usize>,
    entry_bytes: usize,
    /// The exponents tried, of approximate numbers.
    alp: Option<Trials>,
    /// Of texts, the table of symbols chosen, and the bytes of their codes.
    fsst: Option<(&'f Table, usize)>,
    /// Of texts, the table a chunk would have held in itself, and the
    /// bytes of their codes by it, which the chunk is priced by (RULES.md
    /// D1342).
    priced: Option<(&'f Table, usize)>,
}

/// The field of 8 bytes `field` as a signed integer, none of another
/// width.
pub(super) fn integer(field: &[u8]) -> Option<i64> {
    <[u8; FRAMED]>::try_from(field).ok().map(i64::from_le_bytes)
}

impl<'f> Sizer<'f> {
    /// No values yet, of fields of `width` if the type has one, of
    /// approximate numbers if `floats`, of texts the first of `tables`
    /// encodes if given, priced by the second; encoded plain only, unless
    /// `compress`.
    pub(super) fn new(width: Option<usize>, (compress, floats): (bool, bool), tables: Option<(&'f Table, &'f Table)>) -> Sizer<'f> {
        Sizer {
            count: 0,
            compress,
            width,
            varying: 0,
            first: None,
            same: true,
            range: None,
            runs: 0,
            last: None,
            framed: width == Some(FRAMED),
            entries: Xxh3Map::default(),
            entry_bytes: 0,
            alp: (floats && compress && width == Some(FRAMED)).then(Trials::default),
            fsst: tables.filter(|_| compress).map(|(t, _)| (t, 0)),
            priced: tables.filter(|_| compress).map(|(_, t)| (t, 0)),
        }
    }

    /// The table of symbols it sized texts by, if any.
    pub(super) fn table(&self) -> Option<&'f Table> {
        self.fsst.as_ref().map(|(t, _)| *t)
    }

    /// Adds a value, none for a null.
    pub(super) fn add(&mut self, field: Option<&'f [u8]>) {
        self.count = self.count.saturating_add(1);
        let Some(f) = field else { return };
        if let Some(alp) = &mut self.alp {
            alp.add(f);
        }
        for (table, bytes) in self.fsst.iter_mut().chain(self.priced.iter_mut()) {
            *bytes = bytes.saturating_add(table.encoded_len(f));
        }
        self.varying = self.varying.saturating_add(f.len());
        if self.width.is_some_and(|w| w != f.len()) {
            self.width = None;
        }
        match self.first {
            None => self.first = Some(f),
            Some(first) => self.same = self.same && first == f,
        }
        match (integer(f), self.framed) {
            (Some(n), true) => {
                self.range = Some(self.range.map_or((n, n), |(lo, hi)| (lo.min(n), hi.max(n))));
                if self.last != Some(n) {
                    self.runs = self.runs.saturating_add(1);
                    self.last = Some(n);
                }
            }
            (None, _) | (_, false) => self.framed = false,
        }
        if self.entries.len() < MOST_ENTRIES && !self.entries.contains_key(f) {
            let next = self.entries.len();
            self.entries.insert(f, next);
            self.entry_bytes = self.entry_bytes.saturating_add(f.len());
        }
    }

    /// The encoding that takes the fewest bytes, and how many. Texts coded
    /// by symbols are weighed by the price a chunk of them would take with
    /// a table of its own (RULES.md D1342).
    pub(super) fn best(&self) -> (Plan, usize) {
        let base = HEADER.saturating_add(nulls_len(self.count));
        let plain = match self.width {
            Some(w) => (Plan::Fixed(w), base.saturating_add(WORD).saturating_add(self.count.saturating_mul(w))),
            None => (Plan::Varying, base.saturating_add(self.count.saturating_add(1).saturating_mul(WORD)).saturating_add(self.varying)),
        };
        if !self.compress {
            return plain;
        }
        // [DESIGN] (RULES.md D1144) The fewest is kept as each encoding is weighed, the first of the fewest winning, and no
        // list is made. Each is kept by its price and the bytes it takes, which differ only of texts coded by symbols (D1342).
        let mut fewest = (plain.0, plain.1, plain.1);
        let mut found = |(plan, price, bytes): (Plan, usize, usize)| {
            if price < fewest.1 {
                fewest = (plan, price, bytes);
            }
        };
        let alike = |(plan, bytes): (Plan, usize)| (plan, bytes, bytes);
        if self.same {
            found(alike((Plan::Constant, base.saturating_add(WORD).saturating_add(self.first.map_or(0, <[u8]>::len)))));
        }
        // One value throughout is a constant, though a frame of no bits
        // takes a few bytes fewer.
        if let (true, false, Some((lo, hi))) = (self.framed, self.same, self.range) {
            let bits = bits_for(u64::try_from(i128::from(hi).saturating_sub(i128::from(lo))).unwrap_or(u64::MAX));
            let packed = packed_len(self.count, bits).unwrap_or(usize::MAX);
            found(alike((Plan::Frame(lo, bits), base.saturating_add(1 + FRAMED).saturating_add(packed))));
            let runs = runs_len((self.count, self.runs, bits)).unwrap_or(usize::MAX);
            found(alike((Plan::Runs(lo, bits), base.saturating_add(runs))));
        }
        if let Some(((factors, least, bits), bytes)) = self.alp.as_ref().and_then(|a| a.best(self.count)) {
            found(alike((Plan::Alp(factors, least, bits), base.saturating_add(bytes))));
        }
        if let Some(coded) = self.coded(base) {
            found(coded);
        }
        if self.entries.len() < MOST_ENTRIES {
            let bits = bits_for(u64::try_from(self.entries.len().saturating_sub(1)).unwrap_or(u64::MAX));
            let table = self.entries.len().saturating_add(1).saturating_mul(WORD).saturating_add(self.entry_bytes);
            let packed = packed_len(self.count, bits).unwrap_or(usize::MAX);
            found(alike((Plan::Dictionary(bits), base.saturating_add(1 + WORD).saturating_add(table).saturating_add(packed))));
        }
        (fewest.0, fewest.2)
    }

    /// \[DESIGN\] (RULES.md D1342) Of texts coded by symbols past `base`,
    /// the price and the bytes. The price is that of a chunk holding a
    /// table of its own, the table's bytes and the codes by it. The bytes
    /// are the mark that says its table is its group's, and its codes by
    /// that table.
    fn coded(&self, base: usize) -> Option<(Plan, usize, usize)> {
        let ((_, codes), (priced, priced_codes)) = self.fsst.zip(self.priced)?;
        let offsets = self.count.saturating_add(1).saturating_mul(WORD);
        let price = base.saturating_add(priced.bytes()).saturating_add(offsets).saturating_add(priced_codes);
        Some((Plan::Fsst, price, base.saturating_add(MARK).saturating_add(offsets).saturating_add(codes)))
    }
}

/// Appends `fields` to `out` as `plan` writes them, of texts by `table`.
/// Of fixed fields with no null, and of varying ones, their records are
/// copied as the column holds them, end to end (RULES.md D1148).
pub(super) fn encode(plan: Plan, fields: Cells<'_>, (table, sorted): (Option<&Table>, bool), out: &mut Vec<u8>) -> Result<()> {
    match plan {
        Plan::Fixed(width) => {
            out.extend_from_slice(&word(width)?);
            if fields.no_nulls() {
                out.extend_from_slice(fields.span());
                return Ok(());
            }
            for field in fields.iter() {
                match field {
                    Some(f) => out.extend_from_slice(f),
                    None => out.resize(out.len().saturating_add(width), 0),
                }
            }
        }
        Plan::Varying => {
            let mut at = 0_usize;
            out.extend_from_slice(&word(at)?);
            for field in fields.iter() {
                at = at.checked_add(field.map_or(0, <[u8]>::len)).ok_or_else(too_large)?;
                out.extend_from_slice(&word(at)?);
            }
            out.extend_from_slice(fields.span());
        }
        Plan::Constant => {
            let one = fields.iter().flatten().next().unwrap_or_default();
            out.extend_from_slice(&word(one.len())?);
            out.extend_from_slice(one);
        }
        Plan::Frame(least, bits) => framed(fields, (least, bits), out),
        Plan::Dictionary(bits) => dictionary::write(fields, (bits, sorted), out)?,
        Plan::Runs(least, bits) => super::runs::encode(fields, (least, bits), out)?,
        Plan::Alp(factors, least, bits) => super::alp::encode(fields, (factors, least, bits), out)?,
        Plan::Fsst => super::fsst::encode(fields, table.ok_or_else(|| corrupt("texts have no table"))?, out)?,
    }
    Ok(())
}

/// Appends `fields`, of 8 bytes each, as frame of reference of `least`,
/// each difference in `bits`, bit-packed.
fn framed(fields: Cells<'_>, (least, bits): (i64, u32), out: &mut Vec<u8>) {
    out.push(u8::try_from(bits).unwrap_or(u8::MAX));
    out.extend_from_slice(&least.to_le_bytes());
    let deltas = fields.iter().map(|field| {
        let n = field.and_then(integer).map_or(0, |n| i128::from(n).saturating_sub(i128::from(least)));
        u64::try_from(n).unwrap_or(0)
    });
    pack(deltas, bits, out);
}

/// A chunk's values, read in place, as their encoding wrote them.
pub(super) enum Body<'a> {
    Fixed { width: usize, values: &'a [u8] },
    Varying { offsets: &'a [u8], values: &'a [u8] },
    Constant { field: &'a [u8] },
    Frame { least: i64, bits: u32, deltas: &'a [u8] },
    Dictionary { bits: u32, sorted: bool, offsets: &'a [u8], entries: &'a [u8], codes: &'a [u8] },
    Runs(Runs<'a>),
    Alp(Alp<'a>),
    Fsst(Coded<'a>),
}

/// `bytes` from `at` on, `len` of them.
fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| bytes.get(at..end)).ok_or_else(|| corrupt("it is too short"))
}

/// The body of a chunk of `kind`, of `count` values, that `bytes` hold
/// from `at`. Its texts are coded by one of `tables`, its group's or the
/// one read of the same bytes before (`prepared.rs`).
pub(super) fn body<'a>(kind: u8, count: usize, (bytes, at): (&'a [u8], usize), tables: Tables<'a>) -> Result<Body<'a>> {
    let rest = bytes.get(at..).unwrap_or_default();
    match kind {
        FIXED => {
            let width = read_word(rest, 0)?;
            Ok(Body::Fixed {
                width,
                values: slice(rest, WORD, count.checked_mul(width).ok_or_else(|| corrupt("its values are too long"))?)?,
            })
        }
        VARYING => {
            let len = count.checked_add(1).and_then(|n| n.checked_mul(WORD)).ok_or_else(|| corrupt("its count is too large"))?;
            Ok(Body::Varying { offsets: slice(rest, 0, len)?, values: rest.get(len..).unwrap_or_default() })
        }
        CONSTANT => Ok(Body::Constant { field: slice(rest, WORD, read_word(rest, 0)?)? }),
        FRAME => {
            let bits = u32::from(*rest.first().ok_or_else(|| corrupt("it is too short"))?);
            if bits > u64::BITS {
                return Err(corrupt("its differences are wider than 64 bits"));
            }
            let least = integer(slice(rest, 1, FRAMED)?).ok_or_else(|| corrupt("it is too short"))?;
            let deltas = slice(rest, 1 + FRAMED, packed_len(count, bits).ok_or_else(|| corrupt("its values are too long"))?)?;
            Ok(Body::Frame { least, bits, deltas })
        }
        DICTIONARY => {
            let byte = *rest.first().ok_or_else(|| corrupt("it is too short"))?;
            let (bits, sorted) = (u32::from(byte & !SORTED), byte & SORTED != 0);
            if bits > MOST_CODE_BITS {
                return Err(corrupt("its codes are wider than 16 bits"));
            }
            let entries = read_word(rest, 1)?;
            let offsets_len =
                entries.checked_add(1).and_then(|n| n.checked_mul(WORD)).ok_or_else(|| corrupt("its entries are too many"))?;
            let offsets = slice(rest, 1 + WORD, offsets_len)?;
            let entries_len = read_word(offsets, entries.saturating_mul(WORD))?;
            let entries_at = (1 + WORD).saturating_add(offsets_len);
            let held = slice(rest, entries_at, entries_len)?;
            let codes = slice(
                rest,
                entries_at.saturating_add(entries_len),
                packed_len(count, bits).ok_or_else(|| corrupt("its codes are too long"))?,
            )?;
            Ok(Body::Dictionary { bits, sorted, offsets, entries: held, codes })
        }
        RUNS => Ok(Body::Runs(Runs::parse(rest, count)?)),
        ALP => Ok(Body::Alp(Alp::parse(rest, count)?)),
        FSST => Ok(Body::Fsst(Coded::parse(rest, count, tables)?)),
        _ => Err(corrupt("it is of another format")),
    }
}

impl Body<'_> {
    /// Its `n`th value, not null, of type `t`.
    pub(super) fn value(&self, n: usize, t: &DataType) -> Result<Value> {
        let decoded =
            |field: Option<&[u8]>| field.and_then(|f| t.decode_record(f)).ok_or_else(|| corrupt("a value is not one of its column's type"));
        match self {
            Body::Fixed { width, values } => decoded(n.checked_mul(*width).and_then(|at| values.get(at..at.checked_add(*width)?))),
            Body::Varying { offsets, values } => {
                let (from, to) =
                    (read_word(offsets, n.saturating_mul(WORD))?, read_word(offsets, n.saturating_add(1).saturating_mul(WORD))?);
                decoded(values.get(from..to))
            }
            Body::Constant { field } => decoded(Some(field)),
            Body::Runs(runs) => decoded(runs.field(n).as_ref().map(<[u8; FRAMED]>::as_slice)),
            Body::Alp(alp) => decoded(alp.field(n).as_ref().map(<[u8; FRAMED]>::as_slice)),
            Body::Fsst(coded) => decoded(Some(&coded.text(n).ok_or_else(|| corrupt("a text's codes are malformed"))?)),
            Body::Frame { least, bits, deltas } => {
                let delta = get(deltas, *bits, n).ok_or_else(|| corrupt("a value past its end is asked for"))?;
                let sum = i128::from(*least).saturating_add(i128::from(delta));
                let field = i64::try_from(sum).map_err(|_| corrupt("a value is out of its range"))?.to_le_bytes();
                decoded(Some(&field))
            }
            Body::Dictionary { offsets, entries, .. } => {
                let e = usize::from(self.code(n).ok_or_else(|| corrupt("a value past its end is asked for"))?);
                let (from, to) =
                    (read_word(offsets, e.saturating_mul(WORD))?, read_word(offsets, e.saturating_add(1).saturating_mul(WORD))?);
                decoded(entries.get(from..to))
            }
        }
    }
}

impl Body<'_> {
    /// \[DESIGN\] (RULES.md D1171) Of runs, or one value, pushes the values
    /// at positions `from` to `to` to `out`, as `ints` gives them. It
    /// pushes where each run among them ends, past `base`, to `ends`. Both
    /// come of one reading of its runs (`Runs::ints_ends`). It returns
    /// whether it keeps its values so, and none if they are not there. Of
    /// another encoding, nothing is pushed. The runs are unpacked into
    /// `unpacked`, the vectors the scan keeps for it (RULES.md D1315).
    pub(super) fn ints_ending(
        &self,
        (from, to): (usize, usize),
        out: &mut Vec<i64>,
        (ends, base): (&mut Vec<usize>, usize),
        unpacked: &mut Unpacked,
    ) -> Option<bool> {
        match self {
            Body::Runs(runs) => runs.ints_ends((from, to), (out, Some((ends, base))), unpacked).map(|()| true),
            Body::Constant { field } => {
                out.extend(std::iter::repeat_n(words::constant(field)?, to.checked_sub(from)?));
                if to > from {
                    ends.push(base.checked_add(to.checked_sub(from)?)?);
                }
                Some(true)
            }
            Body::Frame { .. } | Body::Alp(_) | Body::Dictionary { .. } | Body::Fixed { .. } | Body::Varying { .. } | Body::Fsst(_) => {
                Some(false)
            }
        }
    }

    /// \[DESIGN\] (RULES.md D1430) Of runs, or one value, pushes to `kept`
    /// the rows at positions `from` to `to` whose value `keeps`, as their
    /// places among them past `base`. A run's value, or the one value, is
    /// tested once (`Runs::kept_of`). It returns whether it keeps its
    /// values so, and none if they are not there. Of another encoding,
    /// nothing is pushed.
    pub(super) fn kept_ending(
        &self,
        (from, to): (usize, usize),
        keeps: &dyn Fn(i64) -> bool,
        (kept, base): (&mut Vec<u32>, u32),
        unpacked: &mut Unpacked,
    ) -> Option<bool> {
        match self {
            Body::Runs(runs) => runs.kept_of((from, to), keeps, (kept, base), unpacked).map(|()| true),
            Body::Constant { field } => {
                let rows = u32::try_from(to.checked_sub(from)?).ok()?;
                if keeps(words::constant(field)?) {
                    kept.extend(base..base.checked_add(rows)?);
                }
                Some(true)
            }
            Body::Frame { .. } | Body::Alp(_) | Body::Dictionary { .. } | Body::Fixed { .. } | Body::Varying { .. } | Body::Fsst(_) => {
                Some(false)
            }
        }
    }

    /// The entry of the `n`th value of a dictionary.
    fn code(&self, n: usize) -> Option<u16> {
        let Body::Dictionary { bits, codes, .. } = self else { return None };
        u16::try_from(get(codes, *bits, n)?).ok()
    }

    /// \[DESIGN\] (RULES.md D354) The field of the `n`th value as written,
    /// of any encoding that keeps its fields whole. Those are fixed,
    /// varying, constant and dictionary, as a truth value's byte is kept.
    pub(super) fn whole_field(&self, n: usize) -> Option<&[u8]> {
        if let Body::Fixed { width, values } = self {
            let at = n.checked_mul(*width)?;
            return values.get(at..at.checked_add(*width)?);
        }
        self.field(n)
    }

    /// The field of the `n`th value of a varying, constant or dictionary
    /// encoding, as written.
    fn field(&self, n: usize) -> Option<&[u8]> {
        match self {
            Body::Varying { offsets, values } => {
                let (from, to) = between(offsets, n)?;
                values.get(from..to)
            }
            Body::Constant { field } => Some(field),
            Body::Dictionary { offsets, entries, .. } => {
                let (from, to) = between(offsets, usize::from(self.code(n)?))?;
                entries.get(from..to)
            }
            Body::Fixed { .. } | Body::Frame { .. } | Body::Runs(_) | Body::Alp(_) | Body::Fsst(_) => None,
        }
    }
}

/// Where the `e`th of the fields `offsets` gives begins and ends.
pub(super) fn between(offsets: &[u8], e: usize) -> Option<(usize, usize)> {
    read_word(offsets, e.checked_mul(WORD)?).ok().zip(read_word(offsets, e.checked_add(1)?.checked_mul(WORD)?).ok())
}

/// The kind byte of `plan`.
pub(super) fn kind_of(plan: Plan) -> u8 {
    match plan {
        Plan::Fixed(_) => FIXED,
        Plan::Varying => VARYING,
        Plan::Constant => CONSTANT,
        Plan::Frame(..) => FRAME,
        Plan::Dictionary(_) => DICTIONARY,
        Plan::Runs(..) => RUNS,
        Plan::Alp(..) => ALP,
        Plan::Fsst => FSST,
    }
}

/// \[DESIGN\] The name of the encoding of `kind`, a chunk's first byte, as
/// INFORMATION_SCHEMA.COLUMN_STORAGE shows it (RULES.md D1165); none of a
/// kind no encoding has.
pub(crate) fn kind_name(kind: u8) -> Option<&'static str> {
    let names = [(FIXED, "FIXED"), (VARYING, "VARYING"), (CONSTANT, "CONSTANT"), (FRAME, "FRAME")];
    let more = [(DICTIONARY, "DICTIONARY"), (RUNS, "RUNS"), (ALP, "ALP"), (FSST, "FSST")];
    names.into_iter().chain(more).find(|&(k, _)| k == kind).map(|(_, name)| name)
}

/// \[DESIGN\] (RULES.md D1342) The name of the encoding of texts coded by
/// a table of symbols, which a group's table of a column is counted with.
pub(crate) fn coded_name() -> Option<&'static str> {
    kind_name(FSST)
}
