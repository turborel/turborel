//! What a base table's description tells of its columns.

use super::{ColumnDesc, QualifiedName, TableDesc};
use crate::value::DataType;

impl TableDesc {
    /// The description of a table `name` with no column, constraint,
    /// engine or option yet, of the first storage, persistent and untyped,
    /// spanning no ranges.
    #[must_use]
    pub fn bare(name: &QualifiedName) -> Self {
        Self {
            periods: Vec::new(),
            typed: None,
            name: name.clone(),
            columns: Vec::new(),
            constraints: Vec::new(),
            engine: String::new(),
            options: Vec::new(),
            generation: 0,
            temporary: None,
            span: 0,
        }
    }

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
