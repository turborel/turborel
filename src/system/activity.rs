//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.TABLE_ACTIVITY
//! (RULES.md D2680) shows what is done to each base table, where
//! TABLE_STATISTICS shows what it holds. It has a row for each base table,
//! with the scans of the table begun, the rows they read, and the rows
//! inserted, updated and deleted, since the database was opened or the
//! table made (`txn/locks/activity.rs`). Of a column store table it also
//! gives the frozen groups its scans read and passed over, and the rows
//! its freezes moved into groups (`TableStorage::group_counts`, RULES.md
//! D2682), and of any other table those are NULL.
//!
//! The counts are read where they are kept, each table's stripes summed.
//! Reading them reads no row, asks for no statistics and gathers none, so
//! a monitor may read the view as often as it likes. A partitioned table's
//! row sums its partitions', as TABLE_STATISTICS's does. COUNTING_SINCE is
//! when its counts began, as the table was made or the database's counts
//! did, and moved by a clock given (RULES.md D2550), the earliest of a
//! partitioned table's partitions.
//!
//! Each table is shown to the users TABLE_STATISTICS shows it to
//! (`sizes::shown`, RULES.md D520).

use std::sync::Arc;

use super::sizes::{maybe, named, shown, when};
use super::statements::time_column;
use super::{Seen, SystemTable, counted, identifier};
use crate::catalog::{ColumnDesc, QualifiedName};
use crate::error::Result;
use crate::storage::{GroupCounts, Row};
use crate::txn::TableCounts;
use crate::value::Value;

/// The columns past the table's name, of every table's counts and then of
/// a column store's own.
const COUNTS: [&str; 5] = ["SCANS", "ROWS_READ", "ROWS_INSERTED", "ROWS_UPDATED", "ROWS_DELETED"];
const GROUP_COUNTS: [&str; 3] = ["GROUPS_READ", "GROUPS_SKIPPED", "ROWS_FROZEN"];

/// TABLE_ACTIVITY.
struct TableActivity;

/// The table.
pub(super) fn tables() -> [Arc<dyn SystemTable>; 1] {
    [Arc::new(TableActivity)]
}

/// The sum of the counts of `leaves`, the partitions of a table or the
/// table alone, and of their groups' if any of them keeps its rows so,
/// and when the earliest of their counts began.
fn counts_of(seen: &Seen<'_>, leaves: &[QualifiedName]) -> (TableCounts, Option<GroupCounts>, i64) {
    let mut all = TableCounts::default();
    let mut groups: Option<GroupCounts> = None;
    let database = seen.state.ran.counts_since.get();
    let mut since: Option<i64> = None;
    for leaf in leaves {
        if let Ok(lock) = seen.state.lock_of(leaf) {
            let began = lock.activity.since(database);
            since = Some(since.map_or(began, |s| s.min(began)));
            let own = lock.activity.now();
            all.scans = all.scans.saturating_add(own.scans);
            all.rows_read = all.rows_read.saturating_add(own.rows_read);
            all.inserted = all.inserted.saturating_add(own.inserted);
            all.updated = all.updated.saturating_add(own.updated);
            all.deleted = all.deleted.saturating_add(own.deleted);
        }
        let Some(own) = seen.state.storage_of(leaf).ok().and_then(|s| s.group_counts()) else { continue };
        let sum = groups.get_or_insert_default();
        sum.groups_read = sum.groups_read.saturating_add(own.groups_read);
        sum.groups_skipped = sum.groups_skipped.saturating_add(own.groups_skipped);
        sum.rows_frozen = sum.rows_frozen.saturating_add(own.rows_frozen);
    }
    (all, groups, since.unwrap_or(database))
}

impl SystemTable for TableActivity {
    fn name(&self) -> &'static str {
        "TABLE_ACTIVITY"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns: Vec<ColumnDesc> = ["TABLE_CATALOG", "TABLE_SCHEMA", "TABLE_NAME"].iter().map(|n| identifier(n, true)).collect();
        columns.extend(COUNTS.into_iter().chain(GROUP_COUNTS).map(|n| counted(n, false)));
        columns.push(time_column("COUNTING_SINCE"));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        for t in shown(seen) {
            let leaves = seen.state.catalog.partitioning().leaves(&t.name);
            let (counts, groups, since) = counts_of(seen, &leaves);
            let mut row = named(seen, &t.name);
            let TableCounts { scans, rows_read, inserted, updated, deleted } = counts;
            row.extend([scans, rows_read, inserted, updated, deleted].map(|n| maybe(Some(n))));
            match groups {
                Some(g) => row.extend([g.groups_read, g.groups_skipped, g.rows_frozen].map(|n| maybe(Some(n)))),
                None => row.extend([Value::Null, Value::Null, Value::Null]),
            }
            row.push(when(Some(since)));
            rows.push(row);
        }
        Ok(rows)
    }
}
