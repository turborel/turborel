//! \[DESIGN\] (RULES.md D1110, D1255, D3900) Keys moved between tables
//! and put in another order. A key of another table whose rows are of the
//! same form is appended as its row is, its words copied at once, and each
//! lane given what it holds beyond them: texts copied once into chunks
//! that never move, or their chunks shared (RULES.md D1411), the values of
//! an approximate number, a datetime or a lane of values as they are. A
//! key of rows of another form is appended a value at a time.

use super::Keys;
use super::lane::{Data, Lane};
use super::texts::Chunks;
use crate::storage::mask::index;

/// The values at `places` of `items`, in that order, a missing one's
/// `missing`.
fn picked<T: Copy>(items: &[T], places: &[u32], missing: T) -> Vec<T> {
    places.iter().map(|&i| items.get(index(i)).copied().unwrap_or(missing)).collect()
}

impl Lane {
    /// Appends to what it holds beyond its words what `other`'s lane,
    /// of its form, holds of its groups at `places`, texts in chunks
    /// shared if `share`.
    fn extend_held(&mut self, other: &Lane, places: &[u32], share: bool) {
        self.nulled |= other.nulled;
        match (&mut self.data, &other.data) {
            (Data::Texts(texts), Data::Texts(theirs)) => {
                if share {
                    texts.extend_shared(theirs, places);
                } else {
                    texts.extend(theirs, places);
                }
            }
            (Data::Floats(numbers), Data::Floats(theirs)) => numbers.extend(picked(theirs, places, 0.0_f64)),
            (Data::Datetimes(datetimes), Data::Datetimes(theirs)) => {
                datetimes.extend(picked(theirs, places, super::lane::NO_DATETIME));
            }
            (Data::Values { values, keys, ends }, Data::Values { values: theirs, keys: their_keys, ends: their_ends }) => {
                for &i in places {
                    let i = index(i);
                    let from = i.checked_sub(1).map_or(Some(0), |before| their_ends.get(before).copied());
                    keys.extend_from_slice(
                        from.zip(their_ends.get(i)).and_then(|(from, &to)| their_keys.get(from..to)).unwrap_or_default(),
                    );
                    ends.push(keys.len());
                    let value = theirs.get(i).cloned().unwrap_or(crate::value::Value::Null);
                    self.heap = self.heap.saturating_add(crate::spill::heap_bytes(&value));
                    values.push(value);
                }
            }
            (Data::Unset | Data::Ints { .. } | Data::Bools, _)
            | (Data::Floats(_) | Data::Datetimes(_) | Data::Texts(_) | Data::Values { .. }, _) => {}
        }
    }

    /// No group yet, of the type of `like`, so its groups are appended as
    /// that type's: of integers of its scale, approximate numbers,
    /// datetimes, truth values or texts. A lane of values or of no type
    /// stays of none, and takes its type of its first value.
    fn typed_as(&mut self, like: &Lane) {
        self.data = match &like.data {
            Data::Ints { scale } => Data::Ints { scale: *scale },
            Data::Floats(_) => Data::Floats(Vec::new()),
            Data::Datetimes(_) => Data::Datetimes(Vec::new()),
            Data::Bools => Data::Bools,
            Data::Texts(_) => Data::Texts(Chunks::default()),
            Data::Unset | Data::Values { .. } => Data::Unset,
        };
    }
}

impl Keys {
    /// Room for `more` groups more, in lanes as `like`'s. Keys of no group
    /// yet take the form of `like`'s lanes, so `like`'s rows are appended as
    /// they are.
    pub(in crate::exec::table) fn reserve(&mut self, like: &Keys, more: usize) {
        if self.len() == 0 {
            for (lane, theirs) in self.lanes.iter_mut().zip(&like.lanes) {
                lane.typed_as(theirs);
            }
            self.reformed();
        }
        self.rows.reserve(more);
        self.lanes.iter_mut().for_each(|lane| lane.reserve_data(more));
    }

    /// \[DESIGN\] (RULES.md D1110, D1255, D3900) Appends the keys at
    /// `places` of `other` as new groups'. Rows of its form are copied whole
    /// and each lane given what it holds beyond them, texts copied once
    /// into its chunks or, if `share`, their chunks shared (RULES.md
    /// D1411). Any other key is appended a value at a time.
    pub(in crate::exec::table) fn extend(&mut self, other: &Keys, places: &[u32], share: bool) {
        self.reserve(other, places.len());
        if self.rows.form != other.rows.form {
            for &i in places {
                let g = self.rows.appended();
                for lane in 0..self.lanes.len() {
                    self.put(lane, g, other.cell(lane, index(i)));
                }
            }
            return;
        }
        for &i in places {
            self.rows.copied(&other.rows, index(i));
        }
        for (lane, theirs) in self.lanes.iter_mut().zip(&other.lanes) {
            lane.extend_held(theirs, places, share);
        }
        let len = self.len();
        for lane in 0..self.lanes.len() {
            self.respanned(lane, len.saturating_sub(places.len())..len);
        }
    }

    /// \[DESIGN\] (RULES.md D3900) Writes to the rows of the groups
    /// `groups` where the `lane`th lane's text of each lies, of a lane of
    /// texts, as the rows copied of another's tell where it lay there.
    pub(super) fn respanned(&mut self, lane: usize, groups: std::ops::Range<usize>) {
        let Some(held) = self.lanes.get(lane) else { return };
        let Data::Texts(texts) = &held.data else { return };
        let at = held.at.saturating_add(2);
        for g in groups {
            if !self.rows.is_null(g, lane) {
                self.rows.set(g, at, texts.span_word(g));
            }
        }
    }

    /// \[DESIGN\] (RULES.md D1110, D1255) Its groups' keys in the order of
    /// `places`, each the number of a group, each column compared as it
    /// was. The rows are copied in that order. A lane of texts keeps its
    /// texts where they are, only what tells where each lies put in that
    /// order. No group turns null by it, so whether one may be null is as
    /// it was (RULES.md D1274).
    pub(in crate::exec::table) fn gathered(mut self, places: &[u32]) -> Keys {
        let mut rows = self.rows.empty_like(places.len());
        for &i in places {
            rows.copied(&self.rows, index(i));
        }
        for lane in &mut self.lanes {
            let nulled = lane.nulled;
            let data = std::mem::take(&mut lane.data);
            lane.data = match data {
                Data::Texts(mut texts) => {
                    texts.gather(places);
                    Data::Texts(texts)
                }
                Data::Floats(numbers) => Data::Floats(picked(&numbers, places, 0.0_f64)),
                Data::Datetimes(datetimes) => Data::Datetimes(picked(&datetimes, places, super::lane::NO_DATETIME)),
                Data::Values { values, keys, ends } => {
                    let mut moved =
                        Lane { data: Data::Values { values: Vec::new(), keys: Vec::new(), ends: Vec::new() }, ..Lane::default() };
                    let held = Lane { data: Data::Values { values, keys, ends }, ..Lane::default() };
                    moved.extend_held(&held, places, false);
                    lane.heap = moved.heap;
                    moved.data
                }
                kept @ (Data::Unset | Data::Ints { .. } | Data::Bools) => kept,
            };
            lane.nulled = nulled;
        }
        self.rows = rows;
        self
    }
}
