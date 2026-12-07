//! \[EXTENSION\] (RULES.md D3788) The rows a branch sends, in a rows
//! message, and how a message holds rows.

use super::ROWS;
use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;
use crate::storage::Row;
use crate::value::codec::{put_row, row};

/// \[EXTENSION\] A rows message written a row at a time, so its sender
/// knows its octets as it grows and ends it where its batch says.
pub struct RowsOut {
    out: Vec<u8>,
    count: usize,
}

impl Default for RowsOut {
    fn default() -> RowsOut {
        let mut out = vec![ROWS];
        out.put_u32(0);
        RowsOut { out, count: 0 }
    }
}

impl RowsOut {
    /// Adds `row`.
    pub fn push(&mut self, row: &Row) {
        put_row(&mut self.out, row);
        self.count = self.count.saturating_add(1);
    }

    /// Its octets and its rows so far.
    pub fn size(&self) -> (usize, usize) {
        (self.out.len(), self.count)
    }

    /// Its bytes, its count in its place.
    pub fn finished(mut self) -> Vec<u8> {
        if let Some(at) = self.out.get_mut(1..5) {
            at.copy_from_slice(&count_of(self.count).to_le_bytes());
        }
        self.out
    }
}

/// Writes `rows`, their count first.
pub(super) fn put_rows(out: &mut Vec<u8>, rows: &[Row]) {
    out.put_u32(count_of(rows.len()));
    for r in rows {
        put_row(out, r);
    }
}

/// The rows `put_rows` wrote.
pub(super) fn rows(r: &mut Reader<'_>) -> Result<Vec<Row>> {
    let count = r.u32()?;
    (0..count).map(|_| row(r)).collect()
}
