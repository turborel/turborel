//! The Unicode data the functions on strings read (RULES.md D3, D106). It
//! is `unicode13.bin`, which `cargo xtask unicode` makes from Unicode
//! 13.0's `UnicodeData.txt`, `CompositionExclusions.txt` and
//! `SpecialCasing.txt`. That is the version the collations and regular
//! expressions read (D60, D61). Its notice is `LICENSE-UNICODE`, beside it.
//! SQL's UPPER and LOWER read its full case mappings too
//! (`functions/strings/fold.rs`, D1448).
//!
//! The file is a magic, the count of each section's records, and then the
//! sections. Each section is of little-endian numbers sorted by code point.
//! The first holds the canonical combining classes not zero, as pairs.
//! Four mappings follow, each as records of a code point and its parts'
//! count and place, and then the parts. They are the full canonical
//! decompositions, the full compatibility decompositions \[UAX #15 §1.3\],
//! the full upper case and the full lower case [XQueryFO §7.4.7, §7.4.8].
//! The last holds the primary composites, each two code points and the one
//! they compose to \[UAX #15 §1.3\].

use std::cmp::Ordering;

use crate::error::{Code, Result, SqlError};

/// The table, generated, and no source to review (RULES.md D3).
const BYTES: &[u8] = include_bytes!("unicode13.bin");
/// What the table begins with.
const MAGIC: &[u8; 8] = b"TBXQF130";
/// How many sections the table has.
const SECTIONS: usize = 10;
/// The octets of a number.
const NUMBER_BYTES: usize = 4;
/// The bytes before the first section, the magic and the counts.
const HEADER: usize = MAGIC.len() + SECTIONS * NUMBER_BYTES;
/// The octets of a record of a pair, of a mapping's record, and of a
/// composite's.
const PAIR_BYTES: usize = 8;
const COMPOSITE_BYTES: usize = 12;
/// Where a mapping record's count sits above its parts' place.
const COUNT_SHIFT: u32 = 24;
/// The bits of a mapping record's parts' place.
const OFFSET_MASK: u32 = (1 << COUNT_SHIFT) - 1;
/// The digest of the table as generated (`cargo xtask unicode`).
#[cfg(test)]
const DIGEST: u64 = 0x7d1f_fd4e_c1cd_5ac9;

/// One section: where it starts, its records and their size.
#[derive(Debug, Clone, Copy, Default)]
struct Section {
    start: usize,
    records: usize,
    size: usize,
}

impl Section {
    /// The `n`-th number of record `i`.
    fn number(self, i: usize, n: usize) -> Option<u32> {
        let at = i.checked_mul(self.size)?.checked_add(self.start)?.checked_add(n.checked_mul(NUMBER_BYTES)?)?;
        let bytes = BYTES.get(at..at.checked_add(NUMBER_BYTES)?)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// The order of record `i`'s first numbers to `key`, number by number.
    fn compare(self, i: usize, key: &[u32]) -> Option<Ordering> {
        for (n, k) in key.iter().enumerate() {
            let order = self.number(i, n)?.cmp(k);
            if order != Ordering::Equal {
                return Some(order);
            }
        }
        Some(Ordering::Equal)
    }

    /// The record whose first numbers are `key`, by a binary search.
    fn find(self, key: &[u32]) -> Option<usize> {
        let (mut low, mut high) = (0, self.records);
        while low < high {
            let middle = low.saturating_add(high.saturating_sub(low).checked_div(2).unwrap_or(0));
            match self.compare(middle, key)? {
                Ordering::Less => low = middle.saturating_add(1),
                Ordering::Greater => high = middle,
                Ordering::Equal => return Some(middle),
            }
        }
        None
    }
}

/// A mapping of code points to sequences of them: its records and parts.
#[derive(Debug, Clone, Copy, Default)]
struct Mapping {
    records: Section,
    parts: Section,
}

impl Mapping {
    /// What `c` maps to, if it maps.
    fn of(self, c: char) -> Option<Vec<char>> {
        let at = self.records.find(&[u32::from(c)])?;
        let counted = self.records.number(at, 1)?;
        let (count, offset) = (counted.checked_shr(COUNT_SHIFT)?, counted & OFFSET_MASK);
        let first = usize::try_from(offset).ok()?;
        (0..usize::try_from(count).ok()?).map(|n| self.parts.number(first.checked_add(n)?, 0).and_then(char::from_u32)).collect()
    }
}

/// Which of the four mappings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Map {
    /// The full canonical decomposition.
    Canonical,
    /// The full compatibility decomposition.
    Compatible,
    /// The full upper case.
    Upper,
    /// The full lower case.
    Lower,
}

/// The table, its sections found.
#[derive(Debug, Clone, Copy)]
pub struct Table {
    classes: Section,
    canonical: Mapping,
    compatible: Mapping,
    upper: Mapping,
    lower: Mapping,
    composites: Section,
}

/// The sections of the table `bytes`, as its header counts their records.
///
/// # Errors
///
/// SQLCODE -916 if `bytes` do not begin with the table's magic number, or
/// hold more or fewer than the sections its header counts.
fn sections(bytes: &[u8]) -> Result<[Section; SECTIONS]> {
    if bytes.get(..MAGIC.len()) != Some(MAGIC.as_slice()) {
        return Err(damaged());
    }
    let sizes = [PAIR_BYTES, PAIR_BYTES, NUMBER_BYTES, PAIR_BYTES, NUMBER_BYTES, PAIR_BYTES, NUMBER_BYTES, PAIR_BYTES, NUMBER_BYTES];
    let mut sections = [Section::default(); SECTIONS];
    let mut start = HEADER;
    for (n, (section, size)) in sections.iter_mut().zip(sizes.into_iter().chain([COMPOSITE_BYTES])).enumerate() {
        let at = MAGIC.len().saturating_add(n.saturating_mul(NUMBER_BYTES));
        let count = bytes.get(at..at.saturating_add(NUMBER_BYTES)).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
        let records = count.and_then(|r| usize::try_from(r).ok()).ok_or_else(damaged)?;
        *section = Section { start, records, size };
        start = records.checked_mul(size).and_then(|b| b.checked_add(start)).ok_or_else(damaged)?;
    }
    if start != bytes.len() {
        return Err(damaged());
    }
    Ok(sections)
}

/// The error of a table that is not what its header says.
fn damaged() -> SqlError {
    SqlError::new(Code::Corrupt, "[DESIGN] the Unicode table of the XQuery functions is damaged")
}

impl Table {
    /// The table, its sections found.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it does not hold what its header says.
    pub fn read() -> Result<Table> {
        let [classes, cr, cp, kr, kp, ur, up, lr, lp, composites] = sections(BYTES)?;
        let mapping = |records, parts| Mapping { records, parts };
        Ok(Table {
            classes,
            canonical: mapping(cr, cp),
            compatible: mapping(kr, kp),
            upper: mapping(ur, up),
            lower: mapping(lr, lp),
            composites,
        })
    }

    /// The canonical combining class of `c` \[UAX #15 §1.3\], 0 of a
    /// starter.
    #[must_use]
    pub fn class(&self, c: char) -> u32 {
        self.classes.find(&[u32::from(c)]).and_then(|at| self.classes.number(at, 1)).unwrap_or(0)
    }

    /// What `c` maps to by `map`, if it maps to anything but itself.
    #[must_use]
    pub fn mapped(&self, c: char, map: Map) -> Option<Vec<char>> {
        match map {
            Map::Canonical => self.canonical,
            Map::Compatible => self.compatible,
            Map::Upper => self.upper,
            Map::Lower => self.lower,
        }
        .of(c)
    }

    /// The primary composite of `first` and `second`, if they have one
    /// \[UAX #15 §1.3\].
    #[must_use]
    pub fn composite(&self, first: char, second: char) -> Option<char> {
        let at = self.composites.find(&[u32::from(first), u32::from(second)])?;
        self.composites.number(at, 2).and_then(char::from_u32)
    }

    /// Whether `c` is the second character of the canonical decomposition
    /// mapping of a primary composite of the table, one of its pairs \[UAX
    /// #15 §1.3\]. The pairs are sorted by their first character, so all are
    /// read; each string asks once.
    #[must_use]
    pub fn composes_second(&self, c: char) -> bool {
        let code = u32::from(c);
        (0..self.composites.records).any(|at| self.composites.number(at, 1) == Some(code))
    }
}

/// The digest of the table, by XXH3-64.
#[cfg(test)]
fn digest() -> u64 {
    crate::hash::xxhash::xxh3_64(BYTES)
}

#[cfg(test)]
mod tests;
