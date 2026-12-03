//! \[DESIGN\] The pairs two meeting leaf entries give when either stands
//! for overflow rows (`overflow.rs`, RULES.md D2752). Each row of the left
//! entry is paired with each of the right one, the right entry's rows read
//! again for each left row, so no more than one row of either side is
//! held. Both trees are pinned by the join, so the rows of a collapsed
//! generation stay until it ends.

use super::super::RTree;
use super::super::node::Entry;
use super::super::overflow::Rows;
use super::Joined;
use crate::error::Result;
use crate::storage::RowId;

/// The rows of one entry, its own or those of its overflow tree.
enum EntryRows {
    One(Option<RowId>),
    Many(Box<Rows>),
}

impl EntryRows {
    fn of(tree: &RTree, entry: &Entry) -> Result<EntryRows> {
        if entry.overflowed() {
            tree.overflow_rows(entry).map(|rows| EntryRows::Many(Box::new(rows)))
        } else {
            Ok(EntryRows::One(Some(entry.id)))
        }
    }

    fn next(&mut self) -> Option<Result<RowId>> {
        match self {
            EntryRows::One(row) => row.take().map(Ok),
            EntryRows::Many(rows) => rows.next().map(|row| row.map(|(row, _)| row)),
        }
    }
}

/// The pairs of the rows of a left and a right entry.
pub(super) struct Product {
    right_tree: RTree,
    left: (Entry, EntryRows),
    right: Entry,
    /// The left row being paired, and the right rows not yet paired with it.
    current: Option<(RowId, EntryRows)>,
}

impl Product {
    /// The pairs of `left`'s rows in `left_tree` with `right`'s in
    /// `right_tree`.
    ///
    /// # Errors
    ///
    /// Storage errors.
    pub(super) fn new((left_tree, left): (&RTree, Entry), (right_tree, right): (&RTree, Entry)) -> Result<Product> {
        let rows = EntryRows::of(left_tree, &left)?;
        Ok(Product { right_tree: right_tree.clone(), left: (left, rows), right, current: None })
    }
}

impl Iterator for Product {
    type Item = Result<Joined>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((left_row, rights)) = &mut self.current {
                match rights.next() {
                    Some(right_row) => {
                        let left_row = *left_row;
                        return Some(right_row.map(|row| ((self.left.0.bounds, left_row), (self.right.bounds, row))));
                    }
                    None => self.current = None,
                }
            }
            let left_row = match self.left.1.next()? {
                Ok(row) => row,
                Err(error) => return Some(Err(error)),
            };
            match EntryRows::of(&self.right_tree, &self.right) {
                Ok(rights) => self.current = Some((left_row, rights)),
                Err(error) => return Some(Err(error)),
            }
        }
    }
}
