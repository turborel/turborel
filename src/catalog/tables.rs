//! What a base table's description tells of its columns.

use super::{ColumnDesc, TableDesc};
use crate::value::DataType;

impl TableDesc {
    /// The position of the column named `name`, if the table has one.
    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }

    /// The position and description of the column named `name`, if any.
    pub fn column_desc(&self, name: &str) -> Option<(usize, &ColumnDesc)> {
        self.columns.iter().enumerate().find(|(_, c)| c.name == name)
    }

    /// The types of the columns at `positions`, such as those of an index's key, if the table has them all.
    pub fn types(&self, positions: &[usize]) -> Option<Vec<DataType>> {
        positions.iter().map(|&p| self.columns.get(p).map(|c| c.data_type.clone())).collect()
    }
}
