//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.TABLE_ACTIVITY
//! (RULES.md D2680) shows what is done to each base table, where
//! TABLE_STATISTICS shows what it holds. It has a row for each base table,
//! with the scans of the table begun, the rows they read, and the rows
//! inserted, updated and deleted, since the database was opened or the
//! table made (`txn/locks/activity.rs`). Of a column store table it also
//! gives the frozen groups its scans read and passed over, and the rows
//! its freezes moved into groups (`TableStorage::activity`, RULES.md
//! D2682), and of any other table those are NULL.
//!
//! Past COUNTING_SINCE come the reads of rows through index entries that
//! tried the hint each entry carries, the leaf its row was in (RULES.md
//! D500, D3718). HINTS_FOUND counts those the hint answered, HINTS_MOVED
//! those of them a leaf right of the one named answered, HINTS_MISSED
//! those whose hint could not answer, and HINTS_ABSENT those whose entry
//! carried none. Each missed or absent read descends the table's tree
//! again, so a monitor sees the second descent a hint saves come back.
//! Of an engine that reads by no hints they are NULL.
//!
//! The counts are read where they are kept, each table's stripes summed.
//! Reading them reads no row, asks for no statistics and gathers none, so
//! a monitor may read the view as often as it likes. A partitioned table's
//! row sums its partitions', as TABLE_STATISTICS's does. COUNTING_SINCE is
//! when its counts began, as the table was made or the database opened,
//! and moved by a clock given (RULES.md D2550), the earliest of a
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
use crate::storage::{GroupCounts, HintCounts, Row};
use crate::txn::TableCounts;
use crate::value::Value;

/// The columns past the table's name, of every table's counts and then of
/// a column store's own.
const COUNTS: [&str; 5] = ["SCANS", "ROWS_READ", "ROWS_INSERTED", "ROWS_UPDATED", "ROWS_DELETED"];
const GROUP_COUNTS: [&str; 3] = ["GROUPS_READ", "GROUPS_SKIPPED", "ROWS_FROZEN"];
/// The columns past COUNTING_SINCE, of the reads by hints (RULES.md D3718).
const HINT_COUNTS: [&str; 4] = ["HINTS_FOUND", "HINTS_MOVED", "HINTS_MISSED", "HINTS_ABSENT"];

/// What `counts_of` sums of a table's partitions.
struct Summed {
    /// The counts the table's lock keeps.
    table: TableCounts,
    /// Of its frozen groups, if any partition keeps its rows so.
    groups: Option<GroupCounts>,
    /// Of its reads by hints, if any partition reads by them.
    hints: Option<HintCounts>,
    /// When the earliest of the counts began.
    since: i64,
}

/// TABLE_ACTIVITY.
struct TableActivity;

/// The table.
pub(super) fn tables() -> [Arc<dyn SystemTable>; 1] {
    [Arc::new(TableActivity)]
}

/// The sum of the counts of `leaves`, the partitions of a table or the
/// table alone, of their groups' if any of them keeps its rows so, and of
/// their reads by hints if any reads by them, and when the earliest of
/// their counts began.
fn counts_of(seen: &Seen<'_>, leaves: &[QualifiedName]) -> Summed {
    let mut all = TableCounts::default();
    let (mut groups, mut hints): (Option<GroupCounts>, Option<HintCounts>) = (None, None);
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
        let Ok(storage) = seen.state.storage_of(leaf) else { continue };
        let engine = storage.activity();
        if let Some(own) = engine.groups {
            let sum = groups.get_or_insert_default();
            sum.groups_read = sum.groups_read.saturating_add(own.groups_read);
            sum.groups_skipped = sum.groups_skipped.saturating_add(own.groups_skipped);
            sum.rows_frozen = sum.rows_frozen.saturating_add(own.rows_frozen);
        }
        if let Some(own) = engine.hints {
            let sum = hints.get_or_insert_default();
            sum.found = sum.found.saturating_add(own.found);
            sum.moved = sum.moved.saturating_add(own.moved);
            sum.missed = sum.missed.saturating_add(own.missed);
            sum.absent = sum.absent.saturating_add(own.absent);
        }
    }
    Summed { table: all, groups, hints, since: since.unwrap_or(database) }
}

impl SystemTable for TableActivity {
    fn name(&self) -> &'static str {
        "TABLE_ACTIVITY"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns: Vec<ColumnDesc> = ["TABLE_CATALOG", "TABLE_SCHEMA", "TABLE_NAME"].iter().map(|n| identifier(n, true)).collect();
        columns.extend(COUNTS.into_iter().chain(GROUP_COUNTS).map(|n| counted(n, false)));
        columns.push(time_column("COUNTING_SINCE"));
        columns.extend(HINT_COUNTS.map(|n| counted(n, false)));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        for t in shown(seen) {
            let leaves = seen.state.catalog.partitioning().leaves(&t.name);
            let Summed { table, groups, hints, since } = counts_of(seen, &leaves);
            let mut row = named(seen, &t.name);
            let TableCounts { scans, rows_read, inserted, updated, deleted } = table;
            row.extend([scans, rows_read, inserted, updated, deleted].map(|n| maybe(Some(n))));
            match groups {
                Some(g) => row.extend([g.groups_read, g.groups_skipped, g.rows_frozen].map(|n| maybe(Some(n)))),
                None => row.extend([Value::Null, Value::Null, Value::Null]),
            }
            row.push(when(Some(since)));
            match hints {
                Some(h) => row.extend([h.found, h.moved, h.missed, h.absent].map(|n| maybe(Some(n)))),
                None => row.extend([Value::Null, Value::Null, Value::Null, Value::Null]),
            }
            rows.push(row);
        }
        Ok(rows)
    }
}
