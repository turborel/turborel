//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.COLUMN_STORAGE
//! (RULES.md D1165) shows what each column of each base table takes, by
//! the way its values are kept. TABLE_STATISTICS shows the same of the
//! whole table (`TableStorage::sizes`).
//!
//! A row is of a column and an encoding. In a column store's frozen groups
//! it is the chunks of one encoding, as each chunk's first byte names it.
//! It gives their count, the rows they hold, their bytes encoded, and the
//! bytes of the pages they take. Reading the view reads every group's
//! pages. A VARCHAR column's lengths lane (RULES.md D1319) shows as rows
//! with the encoding LENGTHS. Those count the column's rows again, so a sum
//! of ROW_COUNT by column leaves them out. A tree's rows, in either store,
//! are one row of the encoding ROW. Its bytes are the rows times the
//! column's mean width as the table's statistics last measured it, or NULL
//! if they never did. It has no chunks and no pages, because the column's
//! values share the tree's pages with the others'. A partitioned table's
//! rows are those of its partitions, one after another. A table whose
//! engine does not know its sizes has no row.
//!
//! The database's owner, and a user granted the role MONITOR, see every
//! column's rows. Any other user sees those of the columns on which it
//! holds a privilege, as COLUMN_STATISTICS shows them.

use std::sync::Arc;

use super::column_stats::on_column;
use super::sizes::{maybe, named, shown, sizes_of};
use super::statements::{count, counted};
use super::{Seen, SystemTable, cardinal, identifier, number, text};
use crate::catalog::{ColumnDesc, Who, applicable};
use crate::error::Result;
use crate::storage::Row;
use crate::value::Value;

/// COLUMN_STORAGE.
struct ColumnStorage;

/// The table.
pub(super) fn tables() -> [Arc<dyn SystemTable>; 1] {
    [Arc::new(ColumnStorage)]
}

impl SystemTable for ColumnStorage {
    fn name(&self) -> &'static str {
        "COLUMN_STORAGE"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns: Vec<ColumnDesc> =
            ["TABLE_CATALOG", "TABLE_SCHEMA", "TABLE_NAME", "COLUMN_NAME"].iter().map(|n| identifier(n, true)).collect();
        columns.push(cardinal("ORDINAL_POSITION", true));
        columns.push(identifier("ENCODING", false));
        columns.push(ColumnDesc { not_null: false, ..counted("CHUNKS") });
        columns.push(counted("ROW_COUNT"));
        columns.extend(["BYTES", "PAGE_BYTES"].map(|n| ColumnDesc { not_null: false, ..counted(n) }));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let every = seen.may_monitor();
        let who = Who::sole(seen.state.catalog.roles(), seen.auth);
        let mut rows = Vec::new();
        for t in shown(seen) {
            let held = applicable(&*seen.state.catalog, who, &t.name).0;
            let leaves = seen.state.catalog.partitioning().leaves(&t.name);
            let Some(sizes) = sizes_of(seen, &leaves, true) else { continue };
            for c in sizes.columns.iter().filter(|c| every || on_column(&held, c.column)) {
                let Some(column) = t.columns.get(c.column) else { continue };
                let mut row = named(seen, &t.name);
                row.extend([text(&column.name), number(c.column.saturating_add(1))]);
                row.push(c.encoding.map_or(Value::Null, text));
                row.extend([maybe(c.chunks), count(c.rows), maybe(c.bytes), maybe(c.page_bytes)]);
                rows.push(row);
            }
        }
        Ok(rows)
    }
}
