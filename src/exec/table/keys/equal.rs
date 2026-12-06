//! \[DESIGN\] (RULES.md D356, D3900) Whether a group's key equals a key
//! given. A group of another table whose rows are of the same form is
//! compared by its row's words at once, then, of each text longer than
//! its words hold (`texts::INLINE`), by its octets, read where the two
//! lie. Rows of one form hold the same words of equal keys (`rows.rs`).
//! A key of any other kind is compared a lane at a time: by the words
//! where its value of the lane gives them, a group's lane of the same
//! form, a batch's integers of the lane's scale (RULES.md D1274) or a
//! batch's text, and by its cell otherwise, as `put_key`'s bytes are
//! equal, made in a scratch vector only where the lane cannot tell by its
//! own values.

use crate::exec::batch::put_key;
use crate::storage::Cell;

use super::super::hash::canonical;
use super::lane::{Data, Form, approx_of, bool_of, datetime_of, exact_of, text_of};
use super::texts::{Chunks, INLINE, compared_len, header, unspaced};
use super::{Key, Keys};

/// \[DESIGN\] (RULES.md D3900) Whether two texts of equal words, the rows'
/// `mine` and `theirs` from a lane's at `at`, of `texts` and
/// `their_texts`, are equal by their octets. Their words hold the length
/// they are compared to, so of a text longer than they hold the octets to
/// that length are compared where the third word of each tells they lie.
fn long_equal(texts: &Chunks, (mine, theirs): (&[u64], &[u64]), their_texts: &Chunks) -> bool {
    let Some(&first) = mine.first() else { return true };
    let len = compared_len(first);
    if len <= INLINE {
        return true;
    }
    let (Some(&a), Some(&b)) = (mine.get(2), theirs.get(2)) else { return false };
    texts.octets_at(a, len).zip(their_texts.octets_at(b, len)).is_some_and(|(x, y)| x == y)
}

/// Whether `mine` and `theirs`, the octets of two texts, are equal, as
/// they are of a lane compared `unpadded` and without their trailing
/// spaces of any other.
fn octets_equal(mine: &[u8], theirs: &[u8], unpadded: bool) -> bool {
    if unpadded { mine == theirs } else { unspaced(mine) == unspaced(theirs) }
}

impl Keys {
    /// Whether group `g`'s key equals `key`, `scratch` the bytes a lane
    /// that cannot tell by its values makes.
    pub(in crate::exec) fn equal(&self, g: usize, key: Key<'_>, scratch: &mut Vec<u8>) -> bool {
        if let Key::Group(other, i) = key
            && self.rows.plain
            && other.rows.form == self.rows.form
        {
            return self.rows_equal(g, other, i);
        }
        (0..self.lanes.len()).all(|lane| self.lane_equal(lane, g, key, scratch))
    }

    /// \[DESIGN\] (RULES.md D3900) Whether group `g`'s key equals group
    /// `i`'s of `other`, whose rows are of its form and hold no lane of
    /// values: their rows' words equal, and each text longer than its
    /// words hold equal by its octets.
    fn rows_equal(&self, g: usize, other: &Keys, i: usize) -> bool {
        let (mine, theirs) = (self.rows.row(g), other.rows.row(i));
        // Word by word, as a row is a few words and a call to compare
        // memory would cost more than they do, the words of where a text
        // lies left out.
        let flags = self.rows.flags();
        let words_equal = |from: usize, count: usize| {
            let span = from..from.saturating_add(count);
            mine.get(span.clone()).zip(theirs.get(span)).is_some_and(|(a, b)| a.iter().zip(b).all(|(x, y)| x == y))
        };
        if mine.len() != theirs.len() || !words_equal(0, flags) {
            return false;
        }
        if !self.lanes.iter().all(|lane| words_equal(lane.at, lane.form().compared())) {
            return false;
        }
        self.lanes.iter().zip(&other.lanes).all(|(lane, them)| {
            let (Data::Texts(texts), Data::Texts(their_texts)) = (&lane.data, &them.data) else { return true };
            let (a, b) = (mine.get(lane.at..).unwrap_or_default(), theirs.get(lane.at..).unwrap_or_default());
            long_equal(texts, (a, b), their_texts)
        })
    }

    /// Whether group `g`'s value of the `lane`th column equals `key`'s.
    fn lane_equal(&self, lane: usize, g: usize, key: Key<'_>, scratch: &mut Vec<u8>) -> bool {
        let told = match key {
            Key::Group(other, i) => self.group_equal(lane, g, (other, i)),
            Key::Row(..) => self.row_equal(lane, g, key),
            Key::Values(_) => None,
        };
        told.unwrap_or_else(|| self.cell_equal(lane, g, key.cell(lane), scratch))
    }

    /// Whether the null bits of the `lane`th column of group `g` and of a
    /// value null if `null` tell the two apart, and if so whether equal.
    fn nulls_tell(&self, lane: usize, g: usize, null: bool) -> Option<bool> {
        let mine = self.rows.is_null(g, lane);
        (mine || null).then_some(mine && null)
    }

    /// Group `g`'s value of the `lane`th column against group `i`'s of
    /// `other`, by their words, if their lanes are of one form that has
    /// words. None of lanes of two forms, or of values.
    fn group_equal(&self, lane: usize, g: usize, (other, i): (&Keys, usize)) -> Option<bool> {
        let (mine, theirs) = (self.lanes.get(lane)?, other.lanes.get(lane)?);
        let form = mine.form();
        if form != theirs.form() || form == Form::Values {
            return None;
        }
        if let Some(told) = self.nulls_tell(lane, g, other.rows.is_null(i, lane)) {
            return Some(told);
        }
        let count = form.compared();
        let (a, b) = (self.rows.words_at(g, mine.at), other.rows.words_at(i, theirs.at));
        if a.get(..count) != b.get(..count) {
            return Some(false);
        }
        let (Data::Texts(texts), Data::Texts(their_texts)) = (&mine.data, &theirs.data) else { return Some(true) };
        Some(long_equal(texts, (a, b), their_texts))
    }

    /// Group `g`'s value of the `lane`th column against `key`'s, a row of a
    /// batch, by its words: a lane of integers against a vector of
    /// integers of its scale (RULES.md D1274), a lane of texts against a
    /// text. None of any other pair.
    fn row_equal(&self, lane: usize, g: usize, key: Key<'_>) -> Option<bool> {
        let held = self.lanes.get(lane)?;
        let words = self.rows.words_at(g, held.at);
        match &held.data {
            Data::Ints { scale } => {
                let (unit, null) = key.word(lane, *scale)?;
                Some(self.nulls_tell(lane, g, null).unwrap_or_else(|| words.first() == Some(&unit.cast_unsigned())))
            }
            Data::Texts(texts) => {
                let cell = key.cell(lane);
                if let Some(told) = self.nulls_tell(lane, g, cell.is_null()) {
                    return Some(told);
                }
                let theirs = text_of(cell)?;
                let given = header(theirs, held.unpadded);
                if words.get(..2) != Some(&given[..]) {
                    return Some(false);
                }
                let len = compared_len(given[0]);
                if len <= INLINE {
                    return Some(true);
                }
                let mine = words.get(2).and_then(|&word| texts.octets_at(word, len));
                Some(mine.is_some_and(|mine| theirs.as_bytes().get(..len) == Some(mine)))
            }
            Data::Unset | Data::Floats(_) | Data::Datetimes(_) | Data::Bools | Data::Values { .. } => None,
        }
    }

    /// Whether group `g`'s value of the `lane`th column equals `cell`, as
    /// their keys' bytes are (`put_key`), the bytes made in `scratch` only
    /// where the lane cannot tell by its own values.
    fn cell_equal(&self, lane: usize, g: usize, cell: Cell<'_>, scratch: &mut Vec<u8>) -> bool {
        if let Some(told) = self.nulls_tell(lane, g, cell.is_null()) {
            return told;
        }
        let Some(held) = self.lanes.get(lane) else { return false };
        // A lane grouped unpadded compares texts by their octets, whatever
        // holds them (RULES.md D1183).
        if held.unpadded
            && let (Some(mine), Some(theirs)) = (text_of(self.cell(lane, g)), text_of(cell))
        {
            return mine == theirs;
        }
        if let Some(equal) = self.typed_equal(lane, g, cell) {
            return equal;
        }
        scratch.clear();
        put_key(cell, scratch);
        let split = scratch.len();
        if let Data::Values { keys, ends, .. } = &held.data {
            let from = g.checked_sub(1).map_or(Some(0), |before| ends.get(before).copied());
            return from.zip(ends.get(g)).and_then(|(from, &to)| keys.get(from..to)) == Some(scratch.as_slice());
        }
        put_key(self.cell(lane, g), scratch);
        scratch.get(..split) == scratch.get(split..)
    }

    /// Whether group `g`'s value of the `lane`th column, not null, equals
    /// `cell`, not null, if the lane tells by its values, as of its own
    /// type or an integer of its scale.
    fn typed_equal(&self, lane: usize, g: usize, cell: Cell<'_>) -> Option<bool> {
        let held = self.lanes.get(lane)?;
        let word = self.rows.words_at(g, held.at).first().copied();
        match &held.data {
            Data::Ints { scale } => {
                let (u, s) = exact_of(cell)?;
                (s == *scale).then(|| word.map(|w| i128::from(w.cast_signed())) == Some(u))
            }
            Data::Floats(_) => Some(word == Some(canonical(approx_of(cell)?))),
            Data::Datetimes(_) => Some(word == Some(datetime_of(cell)?.utc.cast_unsigned())),
            Data::Bools => Some(word == Some(u64::from(bool_of(cell)?))),
            Data::Texts(texts) => {
                let theirs = text_of(cell)?;
                Some(texts.octets(g).is_some_and(|mine| octets_equal(mine, theirs.as_bytes(), held.unpadded)))
            }
            Data::Unset | Data::Values { .. } => None,
        }
    }
}
