//! \[DESIGN\] Texts compressed by a table of their common substrings
//! (RULES.md D31), after FSST (Boncz, Neumann and Leis, "FSST: Fast Random
//! Access String Compression", VLDB 2020). A column's texts in a frozen
//! row group have at most `MOST_SYMBOLS` symbols of 1 to 8 bytes, each
//! written as a one-byte code. A byte no symbol matches at is written as
//! `ESCAPE` and the byte itself. So a value is decoded alone, by its codes.
//! A text of many values alike in their parts, as names, addresses or
//! paths are, takes a part of its bytes. The table is chosen once of all
//! the column's texts in the group, about `SAMPLE` bytes of them in
//! `BLOCKS` runs taken evenly through them, in `ROUNDS` rounds, as FSST
//! chooses it. Each round the texts are encoded with the table so far, and
//! the symbols and the pairs of symbols next to each other that save the
//! most bytes are kept.
//!
//! \[DESIGN\] (RULES.md D1342) The table is written once, in the group's
//! header (`group/header.rs`), and each chunk of the column coded by it
//! finds it through its zone, so a chunk holds its codes and no table. A
//! chunk written while each held a table of its own, of `MOST_OWN` symbols
//! at most, begins with that table and is read by it. The first byte tells
//! the two apart, as no chunk was written with a table of no symbols. Such
//! a table codes every byte as two, which the plain encoding always
//! undercuts (`encoded.rs`).
//!
//! ```text
//! FSST:    0 u8, coded by the group's table | (count + 1) × u32, where
//!          each value's codes begin and the last ends | the codes
//! before:  symbols u8, 1 or more | each: length u8 | its bytes |
//!          (count + 1) × u32 | the codes
//! table:   symbols u8 | each: length u8 | its bytes
//! ```

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use super::fields::Cells;
use super::{WORD, corrupt, read_word, word};
use crate::error::Result;
use crate::kernels::Kernels;

mod decoder;
mod lengths;
mod stepped;
pub(super) use decoder::Decoder;
pub(super) use stepped::{Stepped, Steps};

/// \[DESIGN\] (RULES.md D1342) The most symbols of a table. It is 255,
/// every value of a code's byte but `ESCAPE`, as FSST's table holds
/// (section 3 of the paper). Written, 255 of 8 bytes take 2,296 with
/// their lengths and count, which a group pays once a column.
const MOST_SYMBOLS: usize = 255;
/// \[DESIGN\] (RULES.md D1342) The most symbols of the table a chunk
/// written before D1342 holds in itself. 64 of 8 bytes take 577 with their
/// lengths and count, a fourteenth of a page of 8 KiB. No chunk is written
/// so, but a chunk's encoding is chosen by the price it would take with
/// such a table of its own (`encoded.rs`, `Sizer::best`). So a group's
/// table changes no chunk's encoding.
pub(super) const MOST_OWN: usize = 64;
/// The first byte of a chunk coded by its group's table, where a chunk
/// with a table of its own holds how many symbols it has.
const OF_GROUP: u8 = 0;
/// \[DESIGN\] The longest symbol.
const LONGEST: usize = 8;
/// The code of a byte written as itself, the next.
const ESCAPE: u8 = 255;
/// \[DESIGN\] The bytes of texts a table is chosen by. It is 16 KiB, the
/// sample FSST takes of each 4 MB of strings (section 4.4 of the paper), which a
/// column of a group of 65,536 texts of some 80 bytes is about.
const SAMPLE: usize = 16 << 10;
/// \[DESIGN\] The runs of texts a table is chosen of.
const BLOCKS: usize = 16;
/// \[DESIGN\] The rounds a table is chosen in. FSST found 5 enough for a
/// table to settle, symbols reaching 8 bytes by the third (section
/// 4.4 of the paper).
const ROUNDS: usize = 5;

/// \[DESIGN\] A table of symbols, each its bytes, by code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Table {
    symbols: Vec<Vec<u8>>,
    /// The codes of the symbols that begin with each byte, the longest
    /// first.
    by_first: Vec<Vec<u8>>,
}

impl Table {
    /// The table of `symbols`.
    fn of(symbols: Vec<Vec<u8>>) -> Table {
        let mut by_first: Vec<Vec<u8>> = vec![Vec::new(); 256];
        for (code, s) in symbols.iter().enumerate() {
            let place = s.first().and_then(|&first| by_first.get_mut(usize::from(first)));
            if let (Some(codes), Ok(code)) = (place, u8::try_from(code)) {
                codes.push(code);
            }
        }
        for codes in &mut by_first {
            codes.sort_by_key(|&c| std::cmp::Reverse(symbols.get(usize::from(c)).map_or(0, Vec::len)));
        }
        Table { symbols, by_first }
    }

    /// The code of the longest symbol `text` begins with, and its length.
    /// None if no symbol is.
    fn longest(&self, text: &[u8]) -> Option<(u8, usize)> {
        let codes = self.by_first.get(usize::from(*text.first()?))?;
        codes.iter().find_map(|&c| {
            let s = self.symbols.get(usize::from(c))?;
            text.starts_with(s).then_some((c, s.len()))
        })
    }

    /// Each code of `text`, given to `each` as a symbol's code and its
    /// bytes, or as none and the byte escaped.
    fn codes(&self, text: &[u8], mut each: impl FnMut(Option<u8>, &[u8])) {
        let mut at = 0_usize;
        while let Some(rest) = text.get(at..).filter(|r| !r.is_empty()) {
            let (code, len) = self.longest(rest).map_or((None, 1), |(code, len)| (Some(code), len));
            each(code, rest.get(..len).unwrap_or_default());
            at = at.saturating_add(len);
        }
    }

    /// The bytes `text` encodes in.
    pub(super) fn encoded_len(&self, text: &[u8]) -> usize {
        let mut len = 0_usize;
        self.codes(text, |code, _| len = len.saturating_add(if code.is_some() { 1 } else { 2 }));
        len
    }

    /// Appends `text`, encoded.
    pub(super) fn encode(&self, text: &[u8], out: &mut Vec<u8>) {
        self.codes(text, |code, bytes| {
            if let Some(c) = code {
                out.push(c);
            } else {
                out.push(ESCAPE);
                out.extend_from_slice(bytes);
            }
        });
    }

    /// The table of its first `most` symbols, as one chosen of fewer.
    #[cfg(test)]
    pub(super) fn cut(&self, most: usize) -> Table {
        Table::of(self.symbols.iter().take(most).cloned().collect())
    }

    /// The bytes the table takes written.
    pub(super) fn bytes(&self) -> usize {
        self.symbols.iter().map(|s| s.len().saturating_add(1)).fold(1, usize::saturating_add)
    }

    /// Appends the table, written.
    pub(super) fn write(&self, out: &mut Vec<u8>) {
        out.push(u8::try_from(self.symbols.len()).unwrap_or(u8::MAX));
        for s in &self.symbols {
            out.push(u8::try_from(s.len()).unwrap_or(u8::MAX));
            out.extend_from_slice(s);
        }
    }

    /// \[DESIGN\] The table chosen of `texts`, about `SAMPLE` bytes of them,
    /// as FSST chooses it. They are `BLOCKS` runs of texts one after
    /// another, the runs taken evenly through them. So texts that come in a
    /// pattern are sampled whole, each kind of them, as every n-th would
    /// not be.
    pub(super) fn chosen(texts: &[&[u8]]) -> Table {
        Table::chosen_of(texts, MOST_SYMBOLS)
    }

    /// \[DESIGN\] (RULES.md D1342) The table a chunk of `texts` would
    /// have held in itself before a group held one, of `MOST_OWN` symbols
    /// chosen as `chosen` chooses them, by which a chunk's encoding is
    /// priced.
    pub(super) fn priced(texts: &[&[u8]]) -> Table {
        Table::chosen_of(texts, MOST_OWN)
    }

    /// The table of at most `most` symbols chosen of `texts`, as `chosen`
    /// says.
    fn chosen_of(texts: &[&[u8]], most: usize) -> Table {
        let block = SAMPLE.checked_div(BLOCKS).unwrap_or(SAMPLE);
        let mut sample: Vec<&[u8]> = Vec::new();
        for b in 0..BLOCKS {
            let start = texts.len().saturating_mul(b).checked_div(BLOCKS).unwrap_or(0);
            let mut taken = 0_usize;
            for t in texts.iter().skip(start).take_while(|t| {
                let more = taken < block;
                taken = taken.saturating_add(t.len());
                more
            }) {
                sample.push(t);
            }
        }
        sample.dedup_by(|a, b| std::ptr::eq(*a, *b));
        let mut table = Table::default();
        for _ in 0..ROUNDS {
            table = table.refined(&sample, most);
        }
        table
    }

    /// The table of the symbols that save the most bytes of `sample`
    /// encoded with this one, each saving its length each time it is found.
    /// The candidates are each symbol, each byte escaped, and each two next
    /// to each other joined, if of 8 bytes at most. It keeps `most` of them
    /// at most.
    fn refined(&self, sample: &[&[u8]], most: usize) -> Table {
        let mut gains: HashMap<Packed, usize> = HashMap::new();
        let mut add = |symbol: Packed| {
            let gain = gains.entry(symbol).or_insert(0);
            *gain = gain.saturating_add(usize::from(symbol.1));
        };
        let mut parts: Vec<Packed> = Vec::new();
        for text in sample {
            parts.clear();
            self.codes(text, |_, bytes| parts.push(packed(bytes)));
            for pair in parts.windows(2) {
                if let Some(both) = pair.first().zip(pair.get(1)).and_then(|(&before, &after)| joined(before, after)) {
                    add(both);
                }
            }
            parts.iter().copied().for_each(&mut add);
        }
        let mut ranked: Vec<(Packed, usize)> = gains.into_iter().collect();
        // The most saved first, then the longer, then by their bytes, so
        // the table chosen is the same of the same texts.
        ranked.sort_by(|(a, ga), (b, gb)| gb.cmp(ga).then(b.1.cmp(&a.1)).then(a.cmp(b)));
        Table::of(ranked.into_iter().take(most).map(|(symbol, _)| unpacked(symbol)).collect())
    }
}

/// A symbol of at most 8 bytes, as their bits and its length, so it is
/// counted with no allocation.
type Packed = (u64, u8);

fn packed(bytes: &[u8]) -> Packed {
    let mut word = [0_u8; LONGEST];
    let len = bytes.len().min(LONGEST);
    if let (Some(to), Some(from)) = (word.get_mut(..len), bytes.get(..len)) {
        to.copy_from_slice(from);
    }
    (u64::from_le_bytes(word), u8::try_from(len).unwrap_or(0))
}

fn unpacked((bits, len): Packed) -> Vec<u8> {
    bits.to_le_bytes().get(..usize::from(len)).unwrap_or_default().to_vec()
}

/// `before` then `after`, if they are 8 bytes at most.
fn joined((a, a_len): Packed, (b, b_len): Packed) -> Option<Packed> {
    let len = a_len.checked_add(b_len).filter(|&n| usize::from(n) <= LONGEST)?;
    let shifted = b.checked_shl(u32::from(a_len).checked_mul(8)?).unwrap_or(0);
    Some((a | shifted, len))
}

/// The bytes a chunk coded by its group's table takes before where its
/// values' codes begin, the one byte that says so.
pub(super) const MARK: usize = 1;

/// \[DESIGN\] (RULES.md D1342) Appends `fields`, texts, encoded by
/// `table`, their group's, which the group's header holds. It writes the
/// byte that says so, where each value's codes begin, and the codes.
///
/// # Errors
///
/// SQLCODE -900 if they are longer than a count describes.
pub(super) fn encode(fields: Cells<'_>, table: &Table, out: &mut Vec<u8>) -> Result<()> {
    out.push(OF_GROUP);
    coded(fields, table, out)
}

/// As `encode`, as a chunk was written before D1342. It writes the table
/// in the chunk, then where each value's codes begin, and the codes.
#[cfg(test)]
pub(super) fn encode_own(fields: Cells<'_>, table: &Table, out: &mut Vec<u8>) -> Result<()> {
    table.write(out);
    coded(fields, table, out)
}

/// Appends where the codes of each of `fields` by `table` begin and the
/// last ends, and the codes.
fn coded(fields: Cells<'_>, table: &Table, out: &mut Vec<u8>) -> Result<()> {
    let mut codes = Vec::new();
    out.extend_from_slice(&word(0)?);
    for field in fields.iter() {
        if let Some(f) = field {
            table.encode(f, &mut codes);
        }
        out.extend_from_slice(&word(codes.len())?);
    }
    out.extend_from_slice(&codes);
    Ok(())
}

/// A table of symbols, read. Each code's bytes are a word of 8, with its
/// length, so a code is decoded by a copy of 8 bytes and a cut. The
/// bytes of a word past its symbol's length are zero, so two tables of
/// the same symbols are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Symbols {
    words: [[u8; LONGEST]; MOST_SYMBOLS],
    lens: [u8; MOST_SYMBOLS],
    count: usize,
}

impl Symbols {
    /// The table `bytes` begin with, and the bytes it takes. None if they
    /// are too short, or of a symbol too long or empty. A count's byte
    /// names `MOST_SYMBOLS` at most, so none is of too many.
    pub(super) fn read(bytes: &[u8]) -> Option<(Symbols, usize)> {
        let count = usize::from(*bytes.first()?);
        let (mut words, mut lens) = ([[0_u8; LONGEST]; MOST_SYMBOLS], [0_u8; MOST_SYMBOLS]);
        let mut next = 1_usize;
        for (word, slot) in words.iter_mut().zip(lens.iter_mut()).take(count) {
            let len = *bytes.get(next)?;
            if len == 0 || usize::from(len) > LONGEST {
                return None;
            }
            let from = next.checked_add(1)?;
            next = from.checked_add(usize::from(len))?;
            word.get_mut(..usize::from(len))?.copy_from_slice(bytes.get(from..next)?);
            *slot = len;
        }
        Some((Symbols { words, lens, count }, next))
    }

    /// Appends the table, written as `Table::write` writes it, so a
    /// table read is written again byte for byte.
    pub(super) fn write(&self, out: &mut Vec<u8>) {
        out.push(u8::try_from(self.count).unwrap_or(u8::MAX));
        for (word, &len) in self.words.iter().zip(&self.lens).take(self.count) {
            out.push(len);
            out.extend_from_slice(word.get(..usize::from(len)).unwrap_or_default());
        }
    }

    /// The table of the symbols of `table`, as read of it written.
    pub(super) fn of(table: &Table) -> Option<Symbols> {
        let mut written = Vec::with_capacity(table.bytes());
        table.write(&mut written);
        Symbols::read(&written).map(|(symbols, _)| symbols)
    }

    /// The bytes it takes written, as `Table::bytes` counts them.
    pub(super) fn written(&self) -> usize {
        self.lens.iter().take(self.count).map(|&len| usize::from(len).saturating_add(1)).fold(1, usize::saturating_add)
    }

    /// Appends the text `codes` encode. None if they end in an escape, or
    /// a code is of no symbol.
    pub(super) fn decode(&self, codes: &[u8], out: &mut Vec<u8>) -> Option<()> {
        Decoder::of(self).decode(codes, out)
    }
}

impl Symbols {
    /// \[DESIGN\] (RULES.md D360) The order of the text `codes` encode
    /// against `constant`, each padded with spaces to the other's length,
    /// as `compare_strings` orders two strings. Each symbol's bytes are
    /// compared with the constant's in place, the first that differs
    /// deciding, so no text is decoded and most are told apart by their
    /// first code. UTF-8 orders as the characters it encodes, and a space
    /// is one byte, so bytes order the strings as their characters do.
    /// None if the codes end in an escape, or a code is of no symbol.
    pub(super) fn compare_padded(&self, codes: &[u8], constant: &[u8]) -> Option<Ordering> {
        let (mut codes, mut rest) = (codes.iter(), constant.iter());
        while let Some(&c) = codes.next() {
            let bytes = if c == ESCAPE {
                std::slice::from_ref(codes.next()?)
            } else {
                let code = usize::from(c);
                if code >= self.count {
                    return None;
                }
                self.words.get(code)?.get(..usize::from(*self.lens.get(code)?))?
            };
            for &b in bytes {
                let k = rest.next().copied().unwrap_or(PAD);
                if b != k {
                    return Some(b.cmp(&k));
                }
            }
        }
        Some(rest.find(|&&k| k != PAD).map_or(Ordering::Equal, |k| PAD.cmp(k)))
    }

    /// [ISO/IEC 9075-2:2023 §4.3.2] (RULES.md D1183) The order of the text
    /// `codes` encode against `constant`, neither padded, a prefix the
    /// less, as a collation of NO PAD that orders strings as their octets
    /// do compares them. Each symbol's bytes are compared with the
    /// constant's in place, the first that differs deciding, so no text is
    /// decoded.
    /// None if the codes end in an escape, or a code is of no symbol.
    pub(super) fn compare_unpadded(&self, codes: &[u8], constant: &[u8]) -> Option<Ordering> {
        let (mut codes, mut rest) = (codes.iter(), constant.iter());
        while let Some(&c) = codes.next() {
            let bytes = if c == ESCAPE {
                std::slice::from_ref(codes.next()?)
            } else {
                let code = usize::from(c);
                if code >= self.count {
                    return None;
                }
                self.words.get(code)?.get(..usize::from(*self.lens.get(code)?))?
            };
            for &b in bytes {
                let Some(&k) = rest.next() else { return Some(Ordering::Greater) };
                if b != k {
                    return Some(b.cmp(&k));
                }
            }
        }
        Some(if rest.next().is_some() { Ordering::Less } else { Ordering::Equal })
    }
}

/// The byte a string is padded with as it is compared, a space.
const PAD: u8 = b' ';

/// A table of symbols as a chunk holds it. It is its group's, which the
/// chunk's zone gives (RULES.md D1342). Or it is its own, read of its
/// bytes, or read before of the same bytes and held for the runs of a
/// group (`prepared.rs`).
pub(super) enum Held<'a> {
    Group(&'a Arc<Symbols>),
    Read(Box<Symbols>),
    Given(&'a Symbols),
}

impl std::ops::Deref for Held<'_> {
    type Target = Symbols;

    fn deref(&self) -> &Symbols {
        match self {
            Held::Group(symbols) => symbols,
            Held::Read(symbols) => symbols,
            Held::Given(symbols) => symbols,
        }
    }
}

/// The tables a chunk's texts may be coded by, known before its bytes
/// are parsed. They are its group's, if the group holds one of its column,
/// and its own with the bytes it takes, if read of the same bytes before.
#[derive(Clone, Copy, Default)]
pub(super) struct Tables<'a> {
    pub(super) group: Option<&'a Arc<Symbols>>,
    pub(super) own: Option<(&'a Symbols, usize)>,
}

/// A chunk's texts as codes, read in place. It holds its table and the
/// bytes it takes, where each value's codes begin, and the codes.
pub(super) struct Coded<'a> {
    symbols: Held<'a>,
    table: usize,
    offsets: &'a [u8],
    codes: &'a [u8],
}

impl<'a> Coded<'a> {
    /// The texts of a chunk of `count` values `rest` holds. They are coded
    /// by its group's table, of `tables`, if its first byte says so
    /// (RULES.md D1342). Else they are coded by its own, that of `tables`
    /// if read before, else read.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is coded by its group's table and the group
    /// holds none of its column, its own table is malformed, or it is too
    /// short.
    pub(super) fn parse(rest: &'a [u8], count: usize, tables: Tables<'a>) -> Result<Coded<'a>> {
        let of_group = rest.first() == Some(&OF_GROUP);
        let (symbols, table) = match (of_group, tables.group, tables.own) {
            (true, Some(symbols), _) => (Held::Group(symbols), MARK),
            (true, None, _) => return Err(corrupt("its texts are coded by a table its group does not hold")),
            (false, _, Some((symbols, table))) => (Held::Given(symbols), table),
            (false, _, None) => {
                Symbols::read(rest).map(|(s, table)| (Held::Read(Box::new(s)), table)).ok_or_else(|| corrupt("its table is malformed"))?
            }
        };
        let len = count.checked_add(1).and_then(|n| n.checked_mul(WORD)).ok_or_else(|| corrupt("its count is too large"))?;
        let offsets = rest.get(table..table.saturating_add(len)).ok_or_else(|| corrupt("it is too short"))?;
        Ok(Coded { symbols, table, offsets, codes: rest.get(table.saturating_add(len)..).unwrap_or_default() })
    }

    /// Its own table, and the bytes it takes, to be given when its bytes
    /// are read again. None of a chunk coded by its group's, which its zone
    /// gives each time.
    pub(super) fn table(&self) -> Option<(Box<Symbols>, usize)> {
        match &self.symbols {
            Held::Group(_) => None,
            Held::Read(symbols) => Some((Box::new(**symbols), self.table)),
            Held::Given(symbols) => Some((Box::new(**symbols), self.table)),
        }
    }

    /// Its group's table, if it is coded by it.
    pub(super) fn shared(&self) -> Option<&'a Arc<Symbols>> {
        match &self.symbols {
            Held::Group(symbols) => Some(*symbols),
            Held::Read(_) | Held::Given(_) => None,
        }
    }

    /// Where the codes of value `n` begin and end.
    fn between(&self, n: usize) -> Option<(usize, usize)> {
        read_word(self.offsets, n.checked_mul(WORD)?).ok().zip(read_word(self.offsets, n.checked_add(1)?.checked_mul(WORD)?).ok())
    }

    /// The text of value `n`, decoded.
    pub(super) fn text(&self, n: usize) -> Option<Vec<u8>> {
        let mut text = Vec::new();
        self.symbols.decode(self.codes_of(n)?, &mut text)?;
        Some(text)
    }

    /// The codes of value `n`.
    pub(super) fn codes_of(&self, n: usize) -> Option<&[u8]> {
        let (a, b) = self.between(n)?;
        self.codes.get(a..b)
    }

    /// \[DESIGN\] (RULES.md D1317) A decoder of its table's codes, kept
    /// for the texts a run reads of it.
    pub(super) fn decoder(&self) -> Decoder<'_> {
        Decoder::of(&self.symbols)
    }

    /// The order of value `n` against `constant`, as
    /// `Symbols::compare_unpadded` gives it.
    pub(super) fn compare_unpadded(&self, n: usize, constant: &[u8]) -> Option<Ordering> {
        let (a, b) = self.between(n)?;
        self.symbols.compare_unpadded(self.codes.get(a..b)?, constant)
    }

    /// \[DESIGN\] (RULES.md D360) The order of value `n` against
    /// `constant`, as `Symbols::compare_padded` gives it.
    pub(super) fn compare_padded(&self, n: usize, constant: &[u8]) -> Option<Ordering> {
        let (a, b) = self.between(n)?;
        self.symbols.compare_padded(self.codes.get(a..b)?, constant)
    }

    /// Its table of symbols.
    pub(super) fn symbols(&self) -> &Symbols {
        &self.symbols
    }

    /// \[DESIGN\] (RULES.md D1251, D1359) Whether value `n` matches the
    /// pattern of `steps`, made of this table, as `Steps::matches_on` tells
    /// it, each run of its start skipped by `skipper`, if given, which
    /// may read the codes of the values after it.
    pub(super) fn liked(&self, n: usize, steps: &Steps, skipper: Option<&dyn Kernels>) -> Option<bool> {
        let (a, b) = self.between(n)?;
        steps.matches_on((self.codes.get(a..)?, b.checked_sub(a)?), skipper)
    }
}

// Unit tests of texts read back from their codes, by a group's table and
// by a chunk's own, and of malformed tables and codes refused (RULES.md
// R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
