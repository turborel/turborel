//! \[DESIGN\] (RULES.md D1313) Key lanes written once, each row's key at
//! the place it is given. A morsel that hands its rows on ungrouped knows
//! where each row lies among its partition's before any key is written
//! (`made/apart.rs`), so the keys' rows are made at their size and each
//! value put where it stays, with no row appended a key at a time and
//! none gathered after. Each lane's form is set first, so the rows are
//! laid out once (RULES.md D3900). A lane of integers of one scale has its
//! words written straight from the batches' vectors. Any other is given
//! its values one at a time in the order of the places, as a table's lane
//! takes them, so it is the lane those rows appended and gathered give, of
//! every type.

use super::{Data, Keys};
use crate::storage::mask::index;
use crate::storage::sel::nth;
use crate::storage::{Batch, Cell, Column, Ints, Sel};

/// A morsel's batches as it holds them, each with the rows kept of it.
type Held = [(Batch, Option<Sel>)];

/// The integers of the column at `c` of `batch`, if it holds them so.
fn ints_of(batch: &Batch, c: usize) -> Option<&Ints> {
    if let Some(Column::Ints(ints)) = batch.columns.get(c) { Some(ints) } else { None }
}

/// The scale of the column at `c` of every batch of `held`, if each
/// holds it as integers of one scale.
fn one_scale(held: &Held, c: usize) -> Option<u32> {
    let scale = held.first().and_then(|(batch, _)| ints_of(batch, c)).map(|ints| ints.scale)?;
    held.iter().all(|(batch, _)| ints_of(batch, c).is_some_and(|ints| ints.scale == scale)).then_some(scale)
}

/// The first value not null at `c` of the rows `order` names of `held`.
fn first_value<'h>(held: &'h Held, c: usize, order: &[(u32, u32)]) -> Option<Cell<'h>> {
    let cell = |&(b, r): &(u32, u32)| held.get(index(b)).map(|(batch, _)| batch.cell(c, index(r)));
    order.iter().filter_map(cell).find(|cell| !cell.is_null())
}

impl Keys {
    /// Writes into the `lane`th lane, of integers of the scale of the
    /// column at `c` of every batch of `held`, those integers of the rows
    /// kept, each at its place of `places`, its rows made already. A
    /// null's word is 0, as one appended holds it, no type yet of a lane of
    /// nulls alone, as one appended to has none, and told to hold a null
    /// only if one came (RULES.md D1274).
    fn placed_ints(&mut self, held: &Held, (lane, c): (usize, usize), places: &[u32]) {
        let at = self.lanes.get(lane).map_or(0, |target| target.at);
        let mut place = places.iter();
        let (mut any, mut nulled) = (false, false);
        for (batch, rows) in held {
            let Some(ints) = ints_of(batch, c) else { continue };
            let rows = rows.as_ref().map(Sel::as_slice);
            for n in 0..rows.map_or(batch.rows, <[u32]>::len) {
                let (r, Some(&p)) = (nth(rows, n), place.next()) else { break };
                if ints.is_null(r) {
                    nulled = true;
                    self.rows.set_null(index(p), lane);
                } else {
                    any = true;
                    // A null's unit is left 0, as what its vector holds there
                    // has no meaning (RULES.md D1289).
                    self.rows.set(index(p), at, ints.units.get(r).copied().unwrap_or(0).cast_unsigned());
                }
            }
        }
        let Some(target) = self.lanes.get_mut(lane) else { return };
        target.nulled = nulled;
        if !any {
            // A lane of nulls alone has no type, as one appended to has none.
            target.data = Data::Unset;
            self.reformed();
        }
    }

    /// Writes into the `lane`th lane the values at `c` of the rows `order`
    /// names of `held`, batch and row, the `n`th the value of group `n`,
    /// of any type.
    fn placed_cells(&mut self, held: &Held, (lane, c): (usize, usize), order: &[(u32, u32)]) {
        for (g, &(b, r)) in order.iter().enumerate() {
            if let Some((batch, _)) = held.get(index(b)) {
                self.put(lane, g, batch.cell(c, index(r)));
            }
        }
    }

    /// \[DESIGN\] (RULES.md D1313) The keys of the rows kept of `held`,
    /// of the columns at `at`, the key of the `n`th row as they come at
    /// place `places[n]`, each lane compared as `like`'s is. They are the keys
    /// those rows appended in the order they come and then put in the
    /// order of their places hold. `sources` names the row at each
    /// place, its batch and its row in it.
    pub(in crate::exec::table) fn placed(held: &Held, at: &[usize], (places, sources): (&[u32], &[(u32, u32)]), like: &Keys) -> Keys {
        let mut keys = Keys::with_room(at.len(), places.len());
        // Each lane's form is set before its rows are made, so they are laid
        // out once: integers of one scale, or the type of its first value
        // not null.
        let scales: Vec<Option<u32>> = at.iter().map(|&c| one_scale(held, c)).collect();
        for ((lane, theirs), (&c, scale)) in keys.lanes.iter_mut().zip(&like.lanes).zip(at.iter().zip(&scales)) {
            lane.unpadded = theirs.unpadded;
            lane.data = match scale {
                Some(scale) => Data::Ints { scale: *scale },
                None => first_value(held, c, sources).map_or(Data::Unset, |cell| Data::of(cell, 0)),
            };
            lane.reserve_data(places.len());
        }
        keys.reformed();
        keys.rows.grown(places.len());
        for (lane, (&c, scale)) in at.iter().zip(&scales).enumerate() {
            if scale.is_some() {
                keys.placed_ints(held, (lane, c), places);
            } else {
                keys.placed_cells(held, (lane, c), sources);
            }
        }
        keys
    }
}
