//! \[DESIGN\] (RULES.md D1274) A lane of integers compared by its words.
//! A key looked for in a table comes as a row of a batch or as a group
//! of another table, and where its value of a lane is read from a vector
//! of integers of the lane's scale, the two are equal as their units
//! are. So no cell is made of either and no bytes are written, as the
//! compare by cells does for every type (`Lane::equal`), which any other
//! pair still takes. A table of many groups is found in by a key
//! compared with one group or two, each read from memory the processor
//! does not hold. With no null in the lane (`Lane::is_null`) the compare
//! reads one word of it, not two.
//!
//! \[DESIGN\] (RULES.md D1323) A lane of integers of no fraction is
//! hashed by its words too (`Lane::hash`), as the partitions of a pair of
//! groupings hash each group's key of some of its lanes.

use super::{Data, Key, Lane};
use crate::exec::table::Seed;
use crate::storage::Column;

impl Key<'_> {
    /// \[DESIGN\] (RULES.md D1274) Its value of the `lane`th grouping
    /// column as the units of an integer of `scale`, and whether it is
    /// null, where it is read from a vector of integers of that scale,
    /// a batch's column or another table's lane. None of any other,
    /// which is compared as a cell.
    fn word(self, lane: usize, scale: u32) -> Option<(i64, bool)> {
        let (unit, same, null) = match self {
            Key::Row(batch, at, r) => {
                let Column::Ints(ints) = batch.columns.get(*at.get(lane)?)? else { return None };
                (ints.units.get(r), ints.scale == scale, ints.is_null(r))
            }
            Key::Group(keys, g) => {
                let theirs = keys.lanes.get(lane)?;
                let Data::Ints { units, scale: of } = &theirs.data else { return None };
                (units.get(g), *of == scale, theirs.is_null(g))
            }
            Key::Values(_) => return None,
        };
        same.then(|| (unit.copied().unwrap_or(0), null || unit.is_none()))
    }
}

impl Lane {
    /// \[DESIGN\] (RULES.md D1274) Whether group `g`'s equals `key`'s
    /// value of this lane, the `lane`th, told by their words. That is of
    /// a lane of integers against integers of its scale read from a
    /// vector (`Key::word`), nulls equal to each other alone. None of
    /// any other pair, which is compared as cells.
    pub(super) fn equal_words(&self, g: usize, key: Key<'_>, lane: usize) -> Option<bool> {
        let Data::Ints { units, scale } = &self.data else { return None };
        let (theirs, null) = key.word(lane, *scale)?;
        let mine = self.is_null(g);
        Some(if mine || null { mine && null } else { units.get(g) == Some(&theirs) })
    }

    /// \[DESIGN\] (RULES.md D3851) Whether group `g`'s equals `key`'s
    /// value of this lane, the `lane`th, told by their octets. That is of
    /// a lane of texts against another table's group whose lane holds
    /// texts, nulls equal to each other alone, the octets equal as they
    /// are of a lane compared unpadded and without their trailing spaces
    /// of any other, as `Lane::equal` compares them. No cell is made and
    /// an empty text's chunk is not read. None of any other pair.
    pub(super) fn equal_octets(&self, g: usize, key: Key<'_>, lane: usize) -> Option<bool> {
        let Data::Texts(mine) = &self.data else { return None };
        let Key::Group(keys, at) = key else { return None };
        let other = keys.lanes.get(lane)?;
        let Data::Texts(theirs) = &other.data else { return None };
        let (null, other_null) = (self.is_null(g), other.is_null(at));
        if null || other_null {
            return Some(null && other_null);
        }
        let (a, b) = (mine.octets(g)?, theirs.octets(at)?);
        Some(if self.unpadded { a == b } else { unspaced(a) == unspaced(b) })
    }

    /// \[DESIGN\] (RULES.md D3852) A word of group `g`'s value read, the
    /// first octet of a text's, and whether it is null where the lane may
    /// hold one, so that where it lies is brought near. 0 of a lane of
    /// any other type.
    pub(super) fn touched(&self, g: usize) -> u64 {
        let null = if self.nulled { self.nulls.get(g).copied().map_or(0, u64::from) } else { 0 };
        let word = match &self.data {
            Data::Ints { units, .. } => units.get(g).map_or(0, |&unit| unit.cast_unsigned()),
            Data::Texts(texts) => texts.touched(g),
            Data::Floats(numbers) => numbers.get(g).map_or(0, |f| f.to_bits()),
            Data::Unset | Data::Datetimes(_) | Data::Bools(_) | Data::Values { .. } => 0,
        };
        word ^ null
    }

    /// \[DESIGN\] (RULES.md D1323) The hash of group `g`'s value, the
    /// lane the `place`th of its key, as `Seed::key_cell` gives it of
    /// the value's cell. An integer of no fraction, not null, is hashed
    /// by its word read from the lane's vector, which is the hash its
    /// cell has, with no cell made and no number normalized.
    pub(super) fn hash(&self, g: usize, place: usize, seed: &Seed) -> u64 {
        if let Data::Ints { units, scale: 0 } = &self.data
            && !self.is_null(g)
            && let Some(&unit) = units.get(g)
        {
            return seed.word(unit.cast_unsigned());
        }
        seed.key_cell(place, self.cell(g))
    }
}

/// `octets` without their trailing spaces, as strings compare padded
/// [X3.135-1986 §5.11 GR5], as `trimmed` gives a text.
fn unspaced(octets: &[u8]) -> &[u8] {
    let end = octets.iter().rposition(|&octet| octet != b' ').map_or(0, |last| last.saturating_add(1));
    octets.get(..end).unwrap_or(octets)
}
