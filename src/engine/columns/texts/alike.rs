//! \[DESIGN\] (RULES.md D3902) The texts of a run coded by one table of
//! symbols, each decoded once. A table of symbols codes a text by one
//! rule, so two rows whose codes are the same octets of the same table
//! hold the same text, and the rows read it as one entry, as a
//! dictionary's rows read theirs (RULES.md D1316). FSST (Boncz, Neumann
//! and Leis, VLDB 2020) gives equality on the compressed form this way,
//! and working on compressed data before it is decoded is the gain
//! Abadi, Madden and Ferreira (SIGMOD 2006) measure for operators that
//! meet a value many times. What reads the run's codes, a grouping or a
//! filter, then meets each such text once too. Two code strings may
//! still decode to one text, as an escape and a symbol may give the
//! same octets, and those are two entries of one text, as rows of two
//! chunks are.
//!
//! The codes met are found by their XXH3 hash in slots, each compared by
//! its octets where its hash's slot holds one. They are kept for the run,
//! across its chunks, while the chunks are of one table, which a column's
//! group shares among its chunks (RULES.md D1342). The table is held while
//! its codes are kept, so another table is never taken for it. Rows are
//! entries of their own until a row meets codes met before, and only
//! then are the run's rows given codes, so a run of texts that never
//! repeat is read as it was.

use std::sync::Arc;

use super::Gathered;
use crate::engine::columns::fsst::{Coded, Decoder, Symbols};
use crate::hash::xxhash::xxh3_64;
use crate::storage::mask::index;

/// \[DESIGN\] (RULES.md D3902) The fewest slots codes are found in. A
/// slot is a `u32`, so a 64-octet cache line holds 16, and a run of few
/// texts probes one line. Fewer would save no line, and more would spread
/// a few texts' slots over a second.
const LEAST_SLOTS: usize = LINE.div_euclid(size_of::<u32>());

/// The octets of a cache line.
const LINE: usize = 64;

/// \[DESIGN\] (RULES.md D3902) The rows of a table's run whose codes are
/// looked up before it is judged again whether enough repeat. Of a share
/// near one in `REPEATS`, 1024 rows tell it within about a sixtieth.
const JUDGED: usize = 1024;

/// \[DESIGN\] (RULES.md D3902) One row in this many must meet codes met
/// before for the run to go on looking them up. A row found saves the
/// decoding of its text, and each row looked up costs the XXH3 hash of its
/// codes, a probe and, of one not found, the keeping of its codes. A
/// profile of a grouping by URL measured those at 0.44 of what decoding
/// the rows cost, so below about one row found in two the lookups cost
/// more than the decodings they save.
const REPEATS: usize = 2;

/// \[DESIGN\] (RULES.md D3902) The codes a run met of one table of
/// symbols, and the entry each was given. A slot holds one more than the
/// place of the codes among those met, 0 of none.
#[derive(Debug, Default)]
pub(super) struct Seen {
    /// The table the codes are of, held so no other is taken for it.
    table: Option<Arc<Symbols>>,
    slots: Vec<u32>,
    /// The codes of each text met, one after another, and where each ends.
    codes: Vec<u8>,
    ends: Vec<usize>,
    /// The entry each text met was given.
    entries: Vec<u32>,
    /// The rows looked up of the table, and those that met codes met
    /// before.
    looked: usize,
    found: usize,
    /// Whether the rows of the table are decoded each, as too few repeat.
    off: bool,
}

/// The slot `codes` begin their probe at, in slots `mask` bounds.
fn start(codes: &[u8], mask: usize) -> usize {
    usize::try_from(xxh3_64(codes)).unwrap_or(0) & mask
}

impl Seen {
    /// Begins the rows of a chunk coded by `table`, room for `more`
    /// texts more. The codes of another table are let go.
    fn of(&mut self, table: &Arc<Symbols>, more: usize) {
        if !self.table.as_ref().is_some_and(|held| Arc::ptr_eq(held, table)) {
            self.codes.clear();
            self.ends.clear();
            self.entries.clear();
            self.slots.clear();
            self.table = Some(Arc::clone(table));
            (self.looked, self.found, self.off) = (0, 0, false);
        }
        if self.off {
            return;
        }
        let wanted = self.ends.len().saturating_add(more).saturating_mul(2).max(LEAST_SLOTS).next_power_of_two();
        if wanted > self.slots.len() {
            self.slots.clear();
            self.slots.resize(wanted, 0);
            for n in 0..self.ends.len() {
                let at = self.free_slot(self.codes_at(n));
                if let Some(slot) = self.slots.get_mut(at) {
                    *slot = u32::try_from(n.saturating_add(1)).unwrap_or(0);
                }
            }
        }
    }

    /// The codes of the `n`th text met.
    fn codes_at(&self, n: usize) -> &[u8] {
        let from = n.checked_sub(1).and_then(|before| self.ends.get(before)).copied().unwrap_or(0);
        self.codes.get(from..self.ends.get(n).copied().unwrap_or(from)).unwrap_or_default()
    }

    /// The first free slot of the probe of `codes`.
    fn free_slot(&self, codes: &[u8]) -> usize {
        let mask = self.slots.len().saturating_sub(1);
        let mut at = start(codes, mask);
        while self.slots.get(at).is_some_and(|&slot| slot != 0) {
            at = at.wrapping_add(1) & mask;
        }
        at
    }

    /// Counts a row looked up, `found` if its codes were met, and each
    /// time `JUDGED` rows are, turns the lookups off if fewer than one in
    /// `REPEATS` of them found theirs, the codes met let go, or else
    /// counts the next `JUDGED` anew.
    fn counted(&mut self, found: bool) {
        self.looked = self.looked.saturating_add(1);
        self.found = self.found.saturating_add(usize::from(found));
        if self.looked < JUDGED {
            return;
        }
        if self.found.saturating_mul(REPEATS) < self.looked {
            self.off = true;
            (self.codes, self.ends, self.entries, self.slots) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        }
        (self.looked, self.found) = (0, 0);
    }

    /// The entry of the text `codes` give, if they were met, else the
    /// free slot they would be kept at.
    fn find(&self, codes: &[u8]) -> Result<u32, usize> {
        let mask = self.slots.len().saturating_sub(1);
        let mut at = start(codes, mask);
        while let Some(n) = self.slots.get(at).and_then(|&slot| index(slot).checked_sub(1)) {
            if self.codes_at(n) == codes {
                return self.entries.get(n).copied().ok_or(at);
            }
            at = at.wrapping_add(1) & mask;
        }
        Err(at)
    }

    /// Keeps `codes`, whose text is entry `entry`, at slot `at`.
    fn keep(&mut self, codes: &[u8], entry: u32, at: usize) {
        self.codes.extend_from_slice(codes);
        self.ends.push(self.codes.len());
        self.entries.push(entry);
        if let Some(slot) = self.slots.get_mut(at) {
            *slot = u32::try_from(self.ends.len()).unwrap_or(0);
        }
    }
}

impl Gathered {
    /// \[DESIGN\] (RULES.md D3902) Adds the text of a row whose codes are
    /// `codes` of the table `seeing` began, decoded by `decoder` if the run has not
    /// met them, else the entry they were given. The run's rows are given
    /// codes the first time a row meets codes met before.
    pub(super) fn coded_once(&mut self, decoder: &mut Decoder<'_>, codes: &[u8]) -> Option<()> {
        if self.seen.off {
            decoder.decode(codes, &mut self.octets)?;
            return self.own();
        }
        let found = self.seen.find(codes);
        self.seen.counted(found.is_ok());
        match found {
            Ok(entry) => {
                self.coded()?.push(entry);
                Some(())
            }
            Err(at) => {
                decoder.decode(codes, &mut self.octets)?;
                let entry = self.entry()?;
                if let Some(rows) = &mut self.codes {
                    rows.push(entry);
                }
                if !self.seen.off {
                    self.seen.keep(codes, entry, at);
                }
                Some(())
            }
        }
    }

    /// \[DESIGN\] (RULES.md D3902) Begins a chunk of `more` rows coded by
    /// `coded`'s table, the codes met kept if they are of that table.
    pub(super) fn seeing(&mut self, coded: &Coded<'_>, more: usize) {
        self.seen.of(coded.shared(), more);
    }
}
