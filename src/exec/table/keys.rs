//! \[DESIGN\] (RULES.md D356, D3900) The keys of a table's groups. Each
//! group's key is a row of words (`rows.rs`): a bit a grouping column
//! telling whether its value is null, then the words each column's value
//! is compared by. An integer of the column's scale is its units, an
//! approximate number its bits with -0 as 0, a datetime its instant, a
//! truth value 0 or 1, and a character string two words that give its
//! length and its first twelve octets (`texts.rs`). Two keys of one form
//! are equal as their rows' words are, and their texts longer than twelve
//! octets as those octets are, so a key is compared over one row read in
//! one place and not a vector a column. A column also has a lane
//! (`lane.rs`), which holds what its words do not tell: of its texts the
//! octets, in chunks that never move (RULES.md D1255), of its approximate
//! numbers and datetimes each one as its first row gave it, and of any
//! other type the values with the bytes `spill::put_norm` gives of each.
//!
//! Two keys are equal as those bytes are, as `exec/group.rs` and the spill
//! key them. Integers of the lane's scale compare by their units,
//! approximate numbers by their bits with -0 as 0, datetimes by their
//! instant, texts without their trailing spaces unless the lane is grouped
//! unpadded (RULES.md D1183), nulls equal to each other alone. A value a lane's type cannot hold, an integer of another scale
//! or a value of another type, turns the lane into values once, its groups
//! rewritten and its words given up, so the lanes never disagree with those
//! bytes. A group's value is given as its first row gave it, a CHARACTER
//! string with its spaces, a datetime in its zone.

use crate::exec::batch::put_key;
use crate::storage::{Batch, Cell, Row};
use crate::value::Value;

use super::Seed;

mod columns;
mod equal;
mod lane;
mod moved;
mod placed;
mod rows;
mod shared;
mod texts;
mod words;
mod written;
use lane::{Data, Lane};
use rows::Rows;
use texts::Chunks;
pub(super) use written::written_alone;

/// A key given to a table. It is of a row of a batch, the columns at these
/// places of the row at this place, of values, or of a group of another
/// table.
#[derive(Clone, Copy)]
pub(in crate::exec) enum Key<'a> {
    Row(&'a Batch, &'a [usize], usize),
    Values(&'a [Value]),
    Group(&'a Keys, usize),
}

impl<'a> Key<'a> {
    /// Its value of the `lane`th grouping column, as a cell.
    fn cell(self, lane: usize) -> Cell<'a> {
        match self {
            Key::Row(batch, at, r) => at.get(lane).map_or(Cell::Null, |&c| batch.cell(c, r)),
            Key::Values(values) => values.get(lane).map_or(Cell::Null, Cell::Value),
            Key::Group(keys, g) => keys.cell(lane, g),
        }
    }

    /// Appends to `out` its bytes of `width` columns, as `put_key` gives
    /// them, as a spill partitions it.
    pub(in crate::exec) fn put(self, width: usize, out: &mut Vec<u8>) {
        (0..width).for_each(|lane| put_key(self.cell(lane), out));
    }
}

/// The keys of a table's groups, a row of words each and a lane of each
/// grouping column.
#[derive(Debug, Default)]
pub(in crate::exec) struct Keys {
    lanes: Vec<Lane>,
    rows: Rows,
}

impl Keys {
    /// No group's keys yet, of `width` columns.
    pub(in crate::exec) fn new(width: usize) -> Keys {
        Keys { lanes: (0..width).map(|_| Lane::default()).collect(), rows: Rows::of_width(width) }
    }

    /// As `new`, with room for `room` groups, made once the first value
    /// of each lane tells its type.
    pub(in crate::exec) fn with_room(width: usize, room: usize) -> Keys {
        let mut keys = Keys::new(width);
        keys.lanes.iter_mut().for_each(|lane| lane.room = room);
        keys.rows.room = room;
        keys
    }

    /// How many columns.
    pub(super) fn width(&self) -> usize {
        self.lanes.len()
    }

    /// How many groups.
    fn len(&self) -> usize {
        self.rows.len
    }

    /// These keys, each column `seed` says is grouped unpadded compared so
    /// (`Seed::is_unpadded`).
    pub(super) fn of_seed(mut self, seed: &Seed) -> Keys {
        for (place, lane) in self.lanes.iter_mut().enumerate() {
            lane.unpadded = seed.is_unpadded(place);
        }
        self.reformed();
        self
    }

    /// \[DESIGN\] (RULES.md D3901) The first word of group `g`'s row, read
    /// ahead of a probe that compares it so its line is on its way.
    pub(in crate::exec::table) fn touched(&self, g: usize) -> u64 {
        self.rows.row(g).first().copied().unwrap_or(0)
    }

    /// Group `g`'s value of the `lane`th column, as a cell.
    fn cell(&self, lane: usize, g: usize) -> Cell<'_> {
        if self.rows.is_null(g, lane) {
            return Cell::Null;
        }
        self.lanes.get(lane).map_or(Cell::Null, |held| held.cell(g, self.rows.words_at(g, held.at)))
    }

    /// Appends `key` as a new group's.
    pub(in crate::exec) fn push(&mut self, key: Key<'_>) {
        let g = self.rows.appended();
        for lane in 0..self.lanes.len() {
            self.put(lane, g, key.cell(lane));
        }
    }

    /// Group `g`'s grouping values.
    pub(in crate::exec) fn values(&self, g: usize) -> Row {
        (0..self.lanes.len()).map(|lane| self.cell(lane, g).to_value()).collect()
    }

    /// Appends group `g`'s grouping values to `row`.
    pub(super) fn values_into(&self, g: usize, row: &mut Row) {
        row.extend((0..self.lanes.len()).map(|lane| self.cell(lane, g).to_value()));
    }

    /// \[DESIGN\] (RULES.md D1391) How many groups' values of the `lane`th
    /// grouping column are not null, if it has that lane.
    pub(super) fn not_null_in(&self, lane: usize) -> Option<usize> {
        let held = self.lanes.get(lane)?;
        Some(if held.nulled { (0..self.len()).filter(|&g| !self.rows.is_null(g, lane)).count() } else { self.len() })
    }

    /// Keeps the first `len` groups, the room of the others given back.
    pub(in crate::exec) fn truncate(&mut self, len: usize) {
        self.shorten(len);
        self.rows.words.shrink_to_fit();
        self.lanes.iter_mut().for_each(Lane::shrink);
    }

    /// Keeps the first `len` groups.
    fn shorten(&mut self, len: usize) {
        let len = len.min(self.len());
        self.rows.shorten(len);
        self.lanes.iter_mut().for_each(|lane| lane.shorten(len));
    }

    /// The bytes its rows and lanes hold.
    pub(super) fn bytes(&self) -> usize {
        self.lanes.iter().map(Lane::bytes).fold(self.rows.bytes(), usize::saturating_add)
    }
}

// Unit tests that keys are equal as their bytes are (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
