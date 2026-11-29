//! \[DESIGN\] The bytes a row table takes, as TABLE_STATISTICS and
//! COLUMN_STORAGE show them (`TableStorage::sizes`, RULES.md D522, D1165).
//! Its frozen groups' pages are counted (`rows/frozen.rs`). Each group's
//! come from its header, held or read and then let go (`frozen/held.rs`,
//! RULES.md D1314). Its tree's pages are counted too (`BLinkTree::pages`),
//! which reads its nodes above the leaves. The pages of its long values,
//! its zones and its statistics are not counted.
//!
//! Each column, if asked, shows the chunks of each encoding. Each chunk's
//! kind and bytes are read from the chunk itself (`columns/encoded.rs`), so
//! every group shows them, whichever build wrote it. A column shows the
//! rows they hold, their bytes, and the bytes of the pages they take. The
//! bytes of chunks coded by a table of symbols include their group's
//! table, once a group (RULES.md D1342). The rows of the tree show their
//! number and no bytes. A tree keeps each row whole, so no column of it
//! takes bytes of its own, and the tree's bytes are the table's.
//!
//! Every sum is checked. One past what a count holds (`BIGINT`) is none,
//! never a bound reached and shown as bytes.

use std::collections::BTreeMap;

use super::RowTable;
use crate::engine::columns::group::{Group, Pages, Seal, Zone};
use crate::engine::columns::{coded_name, kind_name};
use crate::error::Result;
use crate::storage::{ColumnSizes, TableSizes, TableStorage};

impl RowTable {
    /// Its bytes, and its columns' if `by_column`. None if a group, a chunk
    /// or a node of its tree cannot be read, or its bytes pass a count's.
    pub(super) fn measured(&self, by_column: bool) -> Option<TableSizes> {
        let directory = self.frozen.directory().ok()?;
        let (_, page) = self.pool.page_count(self.file).ok()?;
        let page = u64::try_from(page).ok()?;
        let mut frozen = 0_u64;
        let mut held = Held::new();
        for entry in &directory.groups {
            // Read for every column and held by none (RULES.md D1314).
            let group = self.group_passed(entry).ok()?;
            let pages = self.pages_for(&group).ok()?;
            // [DESIGN] RULES.md D1146. An extent's own bytes, else its pages'.
            let bytes = entry.summary.extent.map(|p| p.length);
            frozen = within(frozen.checked_add(bytes.or_else(|| u64::try_from(group.pages().ok()?.len()).ok()?.checked_mul(page))?))?;
            for column in (0..group.columns.len()).filter(|_| by_column) {
                add_column(&mut held, (&group, column), (&pages, page))?;
            }
        }
        if !by_column {
            return Some(TableSizes {
                bytes: within(frozen.checked_add(self.tree.pages().ok()?.checked_mul(page)?))?,
                ..TableSizes::default()
            });
        }
        let bytes = within(frozen.checked_add(self.tree.pages().ok()?.checked_mul(page)?))?;
        let in_tree = u64::try_from(self.row_count()).ok()?.saturating_sub(directory.rows());
        let mut columns: Vec<ColumnSizes> = held.into_values().collect();
        if in_tree > 0 {
            for column in 0..self.format.columns() {
                columns.push(ColumnSizes { column, encoding: Some("ROW"), chunks: None, rows: in_tree, bytes: None, page_bytes: None });
            }
            columns.sort_by_key(|c| c.column);
        }
        Some(TableSizes { bytes, estimated: false, columns })
    }
}

/// What is held of each column's chunks of each encoding, by the column's
/// place and the encoding's name.
type Held = BTreeMap<(usize, Option<&'static str>), ColumnSizes>;

/// Adds to `columns` the chunks of the column at `column` of `group`,
/// each by its encoding (`add`), then those of its lengths lane, shown
/// apart (RULES.md D1319), and the table of symbols the group holds of
/// the column, once (`add_table`). None if a chunk cannot be read, or
/// its header was read without the column.
fn add_column<S: Seal>(columns: &mut Held, (group, column): (&Group, usize), (pages, page): (&Pages<'_, S>, u64)) -> Option<()> {
    for zone in group.zones(column).ok()?.unwrap_or_default() {
        add(columns, (column, zone, None), (pages, page)).ok()?;
    }
    for zone in group.lane(column).unwrap_or_default() {
        add(columns, (column, zone, Some(LENGTHS)), (pages, page)).ok()?;
    }
    add_table(columns, column, group.table_bytes(column));
    Some(())
}

/// What INFORMATION_SCHEMA.COLUMN_STORAGE shows as the encoding of the
/// chunks of a column's lengths lane (RULES.md D1319).
const LENGTHS: &str = "LENGTHS";

/// Adds `zone`, a chunk of the column at `column`, to what `columns` holds
/// of its encoding, its kind and bytes read from `pages`, a chunk on a page
/// of its own taking the `page` bytes. A chunk of the column's lengths
/// lane is held under `lane`, the name it is shown by, whatever encodes
/// it.
///
/// # Errors
///
/// As `Pages::with_run`.
fn add<S: Seal>(
    columns: &mut Held,
    (column, zone, lane): (usize, &Zone, Option<&'static str>),
    (pages, page): (&Pages<'_, S>, u64),
) -> Result<()> {
    let (kind, bytes) = pages.with_run(&zone.run, |chunk| Ok((chunk.first().copied(), chunk.len())))?;
    let encoding = lane.or_else(|| kind.and_then(kind_name));
    let sizes = columns.entry((column, encoding)).or_insert(ColumnSizes {
        column,
        encoding,
        chunks: Some(0),
        rows: 0,
        bytes: Some(0),
        page_bytes: Some(0),
    });
    sizes.chunks = sizes.chunks.map(|n| n.saturating_add(1));
    sizes.rows = sizes.rows.saturating_add(u64::from(zone.run.rows));
    sizes.bytes = sizes.bytes.and_then(|n| within(n.checked_add(u64::try_from(bytes).ok()?)));
    let taken = if zone.run.len == 0 { page } else { u64::from(zone.run.len) };
    sizes.page_bytes = sizes.page_bytes.and_then(|n| within(n.checked_add(taken)));
    Ok(())
}

/// \[DESIGN\] Adds the `bytes` of the table of symbols a group holds of the
/// column at `column`, if any, to the bytes of the encoding of the chunks
/// it codes (RULES.md D1342). The table is theirs, written once a group in
/// its header, so their bytes without it would be a table a group short.
/// The header's pages are no column's, so the bytes of pages gain nothing.
fn add_table(columns: &mut Held, column: usize, bytes: usize) {
    if bytes == 0 {
        return;
    }
    let encoding = coded_name();
    let sizes = columns.entry((column, encoding)).or_insert(ColumnSizes {
        column,
        encoding,
        chunks: Some(0),
        rows: 0,
        bytes: Some(0),
        page_bytes: Some(0),
    });
    sizes.bytes = sizes.bytes.and_then(|n| within(n.checked_add(u64::try_from(bytes).ok()?)));
}

/// `n`, if a count (`BIGINT`) holds it.
fn within(n: Option<u64>) -> Option<u64> {
    n.filter(|n| i64::try_from(*n).is_ok())
}

#[cfg(test)]
mod tests;
