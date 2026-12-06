//! \[DESIGN\] (RULES.md D1123) The keys of a table's groups given as the
//! columns of a batch, a group a row. Each column is a vector of its type,
//! integers read of the rows' words and any other lane's vector as it is,
//! with no row of values made of a group, so what reads the groups next
//! reads them as it reads a scan's batches. Each column's value of a row is
//! the value the keys give of that group. A lane of texts gives its chunks
//! as the one buffer a column holds (`Chunks::joined`, RULES.md D1255).

use super::Keys;
use super::lane::Data;
use crate::storage::mask::mask_of;
use crate::storage::{Column, Floats, Ints, Nulls, Texts};

impl Keys {
    /// The `lane`th lane's groups' values as a column, a group a row. That
    /// is its integers' words as a vector, its approximate numbers' vector
    /// as it is, its texts in one buffer, its nulls a mask, or of any other
    /// type the values.
    fn column_of(&mut self, lane: usize) -> Column {
        let len = self.rows.len;
        let nulls: Vec<bool> = (0..len).map(|g| self.rows.is_null(g, lane)).collect();
        let Some(held) = self.lanes.get_mut(lane) else { return Column::Nulls(Nulls::new(len)) };
        let at = held.at;
        match std::mem::take(&mut held.data) {
            Data::Ints { scale } => {
                let units = (0..len).map(|g| self.rows.words_at(g, at).first().map_or(0, |&w| w.cast_signed())).collect();
                Column::Ints(Ints::new(units, scale, mask_of(&nulls)))
            }
            Data::Floats(numbers) => Column::Floats(Floats::new(numbers, mask_of(&nulls))),
            Data::Texts(texts) => {
                let (text, ends) = texts.joined();
                Column::Texts(Texts::new(text, ends, mask_of(&nulls)))
            }
            Data::Values { values, .. } => Column::Values(values),
            data @ (Data::Datetimes(_) | Data::Bools) => {
                if let Some(back) = self.lanes.get_mut(lane) {
                    back.data = data;
                }
                Column::Values((0..len).map(|g| self.cell(lane, g).to_value()).collect())
            }
            Data::Unset => Column::Nulls(Nulls::new(len)),
        }
    }

    /// Its groups' keys as columns, a lane each, in the lanes' order.
    pub(in crate::exec) fn into_columns(mut self) -> Vec<Column> {
        (0..self.lanes.len()).map(|lane| self.column_of(lane)).collect()
    }
}
