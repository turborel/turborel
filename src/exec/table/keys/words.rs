//! \[DESIGN\] (RULES.md D1274) A batch's integers compared with a lane of
//! integers by their words. A key looked for in a table comes as a row of
//! a batch, and where its value of a lane is read from a vector of
//! integers of the lane's scale, the two are equal as their units are, so
//! no cell is made and no bytes are written (`equal.rs`).
//!
//! \[DESIGN\] (RULES.md D1323) A lane of integers of no fraction is
//! hashed by its words too, as the partitions of a pair of groupings hash
//! each group's key of some of its lanes.

use super::lane::Data;
use super::{Key, Keys};
use crate::exec::table::Seed;
use crate::storage::Column;

impl Key<'_> {
    /// \[DESIGN\] (RULES.md D1274) Its value of the `lane`th grouping
    /// column as the units of an integer of `scale`, and whether it is
    /// null, where it is read from a batch's vector of integers of that
    /// scale. None of any other, which is compared otherwise.
    pub(super) fn word(self, lane: usize, scale: u32) -> Option<(i64, bool)> {
        let Key::Row(batch, at, r) = self else { return None };
        let Column::Ints(ints) = batch.columns.get(*at.get(lane)?)? else { return None };
        let unit = ints.units.get(r);
        (ints.scale == scale).then(|| (unit.copied().unwrap_or(0), ints.is_null(r) || unit.is_none()))
    }
}

impl Keys {
    /// \[DESIGN\] (RULES.md D1323) The hash of group `g`'s value of the
    /// `lane`th column, the `place`th of the key hashed, as `Seed::key_cell`
    /// gives it of the value's cell. An integer of no fraction, not null,
    /// is hashed by its word, which is the hash its cell has, with no cell
    /// made and no number normalized.
    fn lane_hash(&self, g: usize, (lane, place): (usize, usize), seed: &Seed) -> u64 {
        let held = self.lanes.get(lane);
        if let Some(held) = held.filter(|held| matches!(held.data, Data::Ints { scale: 0 }))
            && !self.rows.is_null(g, lane)
            && let Some(&unit) = self.rows.words_at(g, held.at).first()
        {
            return seed.word(unit);
        }
        seed.key_cell(place, self.cell(lane, g))
    }

    /// \[DESIGN\] (RULES.md D1113) The hash of group `g`'s key of the
    /// lanes `lanes` alone, by `seed`, as `hash_values` hashes those values
    /// of any vector. So the groups of every morsel that agree on them
    /// agree on it.
    pub(in crate::exec::table) fn hash_of(&self, g: usize, lanes: &[usize], seed: &Seed) -> u64 {
        let mut hashes = lanes.iter().map(|&at| if at < self.lanes.len() { self.lane_hash(g, (at, at), seed) } else { seed.null() });
        let first = hashes.next().unwrap_or_else(|| seed.null());
        hashes.fold(first, |so_far, next| seed.joined(so_far, next))
    }
}
