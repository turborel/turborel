//! \[DESIGN\] The chunks of the row group a scan reads, each opened once
//! for the runs it reads of it (RULES.md D352): a run of a scan is at most
//! a vector of rows, and a chunk compressed holds many more, so each run
//! reopening, unsealing and parsing the chunks it touches read a chunk of
//! 65,536 rows about 32 times a column. A chunk read is kept here, by its
//! column and its first row, its table of symbols read, if it holds one
//! of its own, and, of a dictionary of a type not of character strings,
//! its entries made integers, so the runs after read it by parsing its
//! few header bytes alone. A chunk coded by its group's table keeps none
//! here: each run reads it by the table its zone holds (RULES.md D1342).
//!
//! \[DESIGN\] (RULES.md D1298, D1252) Nothing is made of a dictionary of
//! texts as it is opened, and nothing of it is kept. A run that asks for
//! its rows as text copies the entries it reads from the chunk's own
//! octets into the run's vector, where they are judged UTF-8 with the
//! rest of the run (`texts.rs`). A conjunct judged of the chunk where its
//! octets lie, a value read alone and a length taken of its ends open the
//! chunk and ask for no text, so they pay for no check and no copy.
//!
//! The bytes of a chunk whose page passed through no encoding are not
//! kept (RULES.md D1094): each run reads them in the pool, its page held
//! while the run is decoded of it and no longer, so a chunk is never
//! copied to be read. A page of frozen rows is not written again while a
//! reader holds its group, and one found in the pool is found by a hash
//! and a latch, which costs less than copying it. Only the bytes of a
//! chunk whose page had to be opened by its encodings are kept, owned,
//! as opening it once for all its runs is what D352 saves.
//!
//! A scan reads a group's runs in order, so a chunk ended before the one
//! read is not read again: it is let go then, and a column keeps at most
//! `KEPT` chunks, so what is held is about a run's chunks a column, never
//! a whole group. The scan lets every chunk go as it takes up the next
//! group (`clear`). What is held is one run's metadata and bytes, so it is
//! charged to no work grant. The bytes of a chunk let go are kept to hold
//! the next one's, so a scan allocates them about once a column, not once
//! a chunk. The codes of the group's sketches a scan reads are kept here
//! too, with what each code says of each conjunct, until the next group,
//! and the vectors the runs of a chunk kept as runs are unpacked into
//! (RULES.md D1315).

use std::collections::VecDeque;

use super::fsst::{Symbols, Tables};
use super::group::{Pages, Seal, Zone};
use super::{Chunk, padding};
use crate::error::Result;
use crate::storage::Mask;
use crate::value::DataType;

/// \[DESIGN\] The most chunks of a column held: a run of 2,048 rows spans
/// one or two of a compressed column, and of a plain one, up to a few
/// dozen of 8,192-byte pages of wide values.
const KEPT: usize = 64;

/// A chunk opened, and what is made of it once.
struct Held {
    /// Its first row in the group, and the row past its last.
    first: u32,
    end: u32,
    /// Its bytes, opened; none kept of a chunk read in the pool.
    bytes: Vec<u8>,
    /// Whether its bytes are read in the pool by each run, as its page
    /// passed through no encoding (RULES.md D1094).
    in_place: bool,
    table: Option<(Box<Symbols>, usize)>,
    made: Made,
}

/// Of a chunk, what its runs share: of a dictionary of a type not of
/// character strings, its entries as integers.
#[derive(Default)]
pub struct Made {
    pub(super) words: Option<Vec<i64>>,
}

/// \[DESIGN\] The chunks opened of the group being read.
#[derive(Default)]
pub struct Prepared {
    /// Each column's chunks held, by its number.
    columns: Vec<VecDeque<Held>>,
    /// The bytes of chunks let go, to hold the next ones'.
    spare: Vec<Vec<u8>>,
    /// The columns given measured, and the lengths held of a run
    /// (`prepared/lengths.rs`, RULES.md D1267).
    lengths: lengths::Lengths,
    /// What is read and made of the group's sketches (`sketch.rs`).
    pub(super) sketches: super::sketch::Held,
    /// The steps of the scan's LIKEs by the tables of symbols its chunks
    /// are coded by (`fsst/stepped.rs`, RULES.md D1251), kept from group
    /// to group, as each is found again by its table.
    pub(super) stepped: super::fsst::Stepped,
    /// The vectors a chunk's runs are unpacked into as its rows are read
    /// (`runs.rs`, RULES.md D1315), kept from run to run and from group
    /// to group, so a reading makes none.
    pub(super) unpacked: super::runs::Unpacked,
    /// How many chunks were opened, as a test counts them.
    #[cfg(test)]
    pub(super) opened: usize,
}

impl Prepared {
    /// Lets every chunk go, as the next group is taken up.
    pub fn clear(&mut self) {
        let Prepared { columns, spare, sketches, lengths, .. } = self;
        sketches.clear();
        lengths.clear();
        for kept in columns {
            spare.extend(kept.drain(..).map(|h| h.bytes));
        }
        spare.truncate(KEPT);
    }

    /// What `read` makes of the chunk `zone` of column `column` of type
    /// `t`, and what is made of it once: kept if read before, else read
    /// of `pages`, the chunks of the column ended before it let go.
    ///
    /// # Errors
    ///
    /// As `Pages::with_run`; SQLCODE -916 if the chunk is malformed;
    /// `read`'s.
    pub fn with<S: Seal, T>(
        &mut self,
        pages: &Pages<'_, S>,
        (column, zone, t): (usize, &Zone, &DataType),
        read: impl FnOnce(&Chunk<'_>, &Made) -> Result<T>,
    ) -> Result<T> {
        let first = zone.run.first;
        if self.columns.len() <= column {
            self.columns.resize_with(column.saturating_add(1), VecDeque::new);
        }
        let Prepared {
            columns,
            spare,
            #[cfg(test)]
            opened,
            ..
        } = &mut *self;
        let kept = columns.get_mut(column).ok_or_else(|| super::corrupt("a column held is gone"))?;
        let Some(at) = kept.iter().position(|h| h.first == first) else {
            while kept.front().is_some_and(|h| h.end <= first) || kept.len() >= KEPT {
                spare.extend(kept.pop_front().map(|h| h.bytes));
            }
            let (held, read) = open(pages, (zone, t), spare.pop().unwrap_or_default(), read)?;
            kept.push_back(held);
            #[cfg(test)]
            {
                *opened = opened.saturating_add(1);
            }
            return read;
        };
        let held = kept.get(at).ok_or_else(|| super::corrupt("a chunk held is gone"))?;
        // Its group's table by its zone, its own as read when it was opened (RULES.md D1342).
        let tables = Tables { group: zone.table.as_ref(), own: held.table.as_ref().map(|(s, len)| (&**s, *len)) };
        if held.in_place {
            // Its page is held while the run is decoded of it.
            return pages.with_run(&zone.run, |bytes| read(&Chunk::parse_with(bytes, tables)?, &held.made));
        }
        read(&Chunk::parse_with(&held.bytes, tables)?, &held.made)
    }
}

/// The chunk `zone`, of a column of type `t`, read of `pages`, and what
/// its runs share made of it: its bytes kept in `bytes` only if its page
/// had to be opened by its encodings. \[DESIGN\] (RULES.md D1357) What
/// `read` makes of the chunk is made as it is opened, its page held and
/// the chunk parsed once for both, and given with it.
fn open<S: Seal, T>(
    pages: &Pages<'_, S>,
    (zone, t): (&Zone, &DataType),
    mut bytes: Vec<u8>,
    read: impl FnOnce(&Chunk<'_>, &Made) -> Result<T>,
) -> Result<(Held, Result<T>)> {
    bytes.clear();
    let (table, made, in_place, read) = pages.with_run_told(&zone.run, |octets, in_place| {
        if !in_place {
            bytes.extend_from_slice(octets);
        }
        let chunk = Chunk::parse_of(octets, zone)?;
        // Entries as integers of a type not of character strings. Those
        // of texts are read of the chunk by each run (RULES.md D1252).
        let made = Made { words: if padding(t).is_some() { None } else { chunk.body.entry_words() } };
        let read = read(&chunk, &made);
        Ok((chunk.table(), made, in_place, read))
    })?;
    let held = Held { first: zone.run.first, end: zone.run.first.saturating_add(zone.run.rows), bytes, in_place, table, made };
    Ok((held, read))
}

impl Chunk<'_> {
    /// As `ints`, of what is made of it once, `made`.
    pub(super) fn ints_made(
        &self,
        (from, to): (usize, usize),
        outs: (&mut Vec<i64>, &mut Mask),
        (made, kernels): (&Made, &dyn crate::kernels::Kernels),
    ) -> Option<()> {
        self.ints_with((from, to), outs, (made.words.as_deref(), kernels))
    }

    /// \[DESIGN\] (RULES.md D360) Its value at position `n`, of 8 bytes, as
    /// an integer, read alone (`encoded::Body::int_at`), of what is made of
    /// it once, `made`: none if its encoding does not hold it.
    pub(super) fn int_made(&self, n: usize, made: &Made) -> Option<i64> {
        if n >= self.count {
            return None;
        }
        self.body.int_at(n, made.words.as_deref())
    }
}

mod lengths;

#[cfg(test)]
mod tests;
