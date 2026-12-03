//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.TABLE_STATISTICS
//! and INDEX_STATISTICS (RULES.md D522) show what each base table holds
//! and takes, and how each index is used, as the database knows it now.
//!
//! TABLE_STATISTICS has a row for each base table. It gives the engine, the
//! rows, the bytes the table takes (`TableStorage::sizes`), and whether some
//! of them are estimated. It also gives when a transaction that wrote the
//! table last committed, and when its engine's maintenance last did some
//! work on it. The table's lock (`txn/locks.rs`) keeps both times since
//! the database was opened. A partitioned table's row sums its partitions.
//! COUNTING_SINCE is when the database's counts began, which the times
//! are kept from (RULES.md D2550). A table made since has them from its
//! making.
//!
//! INDEX_STATISTICS has a row for each index. It gives the method, and the
//! searches made of the index and the entries they gave (`index/uses.rs`)
//! since the database was opened or the index made. It also gives what the
//! method knows of the entries, height and bytes (`Index::sizes`), and the
//! distinct keys the index counts, as the planner reads them
//! (`State::distinct_keys`, RULES.md D992). COUNTING_SINCE is when its
//! counts of searches began, as it was made or the database was, and
//! moved by a clock given (RULES.md D2550).
//!
//! The database's owner, and a user granted the role MONITOR the owner
//! created (`Seen::may_monitor`, RULES.md D520), see every table's and
//! index's row. Any other user sees those of the tables on which it holds
//! a privilege, as the views of the Information Schema show what is
//! "accessible to" it.

use std::sync::Arc;

use super::column_stats::whole;
use super::statements::{time, time_column};
use super::{Seen, SystemTable, catalog_name, count, counted, identifier, text, text_column, yes};
use crate::catalog::{ColumnDesc, IndexDesc, QualifiedName, TableDesc, Who, applicable};
use crate::error::Result;
use crate::storage::{Row, TableSizes};
use crate::value::{BIGINT_PRECISION, Value, pow10};

/// The longest YES or NO.
const YES_LENGTH: u32 = 3;

/// TABLE_STATISTICS.
struct TableStatistics;

/// INDEX_STATISTICS.
struct IndexStatistics;

/// The tables.
pub(super) fn tables() -> [Arc<dyn SystemTable>; 2] {
    [Arc::new(TableStatistics), Arc::new(IndexStatistics)]
}

/// The base tables `seen` shows, in order of name.
pub(super) fn shown<'a>(seen: &Seen<'a>) -> Vec<&'a TableDesc> {
    let every = seen.may_monitor();
    let who = Who::sole(seen.state.catalog.roles(), seen.auth);
    let mut tables: Vec<&TableDesc> =
        seen.state.catalog.tables().into_iter().filter(|t| every || !applicable(&*seen.state.catalog, who, &t.name).0.is_empty()).collect();
    tables.sort_by(|a, b| (&a.name.auth, &a.name.ident).cmp(&(&b.name.auth, &b.name.ident)));
    tables
}

/// The three columns naming a table.
fn table_columns() -> Vec<ColumnDesc> {
    ["TABLE_CATALOG", "TABLE_SCHEMA", "TABLE_NAME"].iter().map(|n| identifier(n, true)).collect()
}

/// The three values naming `name`.
pub(super) fn named(seen: &Seen<'_>, name: &QualifiedName) -> Row {
    vec![catalog_name(seen), text(&name.auth), text(&name.ident)]
}

/// Whether a column of counts (`counted`) holds `n`. Such a column is of
/// `BIGINT_PRECISION` digits, fewer than an `i64` has.
fn fits_count(n: u64) -> bool {
    pow10(BIGINT_PRECISION).is_some_and(|limit| i128::from(n) < limit)
}

/// A count, or the null value of none or of one past what a column of
/// counts (`BIGINT`) holds.
pub(super) fn maybe(n: Option<u64>) -> Value {
    n.filter(|n| fits_count(*n)).map_or(Value::Null, count)
}

/// A time, an instant the clock read, or the null value.
pub(super) fn when(at: Option<i64>) -> Value {
    at.map_or(Value::Null, |unix| time(crate::value::datetime::utc_of_unix(unix)))
}

/// The bytes of `leaves`, the partitions of a table or the table alone.
/// They are none if one does not know its own, or if their sum passes
/// what a count holds.
pub(super) fn sizes_of(seen: &Seen<'_>, leaves: &[QualifiedName], columns: bool) -> Option<TableSizes> {
    let mut all = TableSizes::default();
    for leaf in leaves {
        let own = seen.state.storage_of(leaf).ok()?.sizes(columns)?;
        all.bytes = all.bytes.checked_add(own.bytes).filter(|n| fits_count(*n))?;
        all.estimated |= own.estimated;
        all.columns.extend(own.columns);
    }
    Some(all)
}

/// The latest of `leaves`' stamps, of when each was last changed and when
/// it was last compacted.
fn stamps_of(seen: &Seen<'_>, leaves: &[QualifiedName]) -> (Option<i64>, Option<i64>) {
    let stamps = leaves.iter().filter_map(|leaf| seen.state.lock_of(leaf).ok().map(|lock| lock.stamps()));
    stamps.fold((None, None), |(c, m), (changed, compacted)| (c.max(changed), m.max(compacted)))
}

impl SystemTable for TableStatistics {
    fn name(&self) -> &'static str {
        "TABLE_STATISTICS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns = table_columns();
        columns.push(identifier("ENGINE_NAME", true));
        columns.push(counted("ROW_COUNT", false));
        columns.push(counted("BYTES", false));
        columns.push(text_column(("BYTES_ESTIMATED", YES_LENGTH), false));
        columns.push(time_column("LAST_CHANGED"));
        columns.push(time_column("LAST_COMPACTED"));
        columns.push(time_column("COUNTING_SINCE"));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        for t in shown(seen) {
            let leaves = seen.state.catalog.partitioning().leaves(&t.name);
            let live = seen.state.row_count(&t.name).and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
            let sizes = sizes_of(seen, &leaves, false);
            let (changed, compacted) = stamps_of(seen, &leaves);
            let mut row = named(seen, &t.name);
            row.extend([text(&t.engine), maybe(Some(live)), maybe(sizes.as_ref().map(|s| s.bytes))]);
            row.extend([sizes.map_or(Value::Null, |s| yes(s.estimated)), when(changed), when(compacted)]);
            row.push(when(Some(seen.state.ran.counts_since.get())));
            rows.push(row);
        }
        Ok(rows)
    }
}

impl SystemTable for IndexStatistics {
    fn name(&self) -> &'static str {
        "INDEX_STATISTICS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns = table_columns();
        columns.extend([identifier("INDEX_NAME", true), identifier("METHOD_NAME", true)]);
        let known = ["SEARCHES", "ENTRIES_READ", "ENTRY_COUNT", "HEIGHT", "BYTES", "DISTINCT_KEYS"];
        columns.extend(known.into_iter().map(|n| counted(n, false)));
        columns.push(time_column("COUNTING_SINCE"));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        for t in shown(seen) {
            let mut of: Vec<&IndexDesc> = seen.state.catalog.indexes(&t.name);
            // An index being built, or built again, is not one yet.
            of.retain(|ix| !seen.state.building.contains(&ix.name));
            of.sort_by(|a, b| a.name.cmp(&b.name));
            for ix in of {
                let uses = seen.state.uses_of(&ix.name);
                let (searches, entries) = uses.as_ref().map_or((0, 0), |uses| uses.totals());
                let index = seen.state.index_of(&ix.name).ok();
                let sizes = index.map(|index| index.sizes()).unwrap_or_default();
                let keys = whole(index.and_then(|index| seen.state.distinct_keys(&t.name, &**index)));
                let mut row = named(seen, &t.name);
                row.extend([text(&ix.name), text(&ix.method), maybe(Some(searches)), maybe(Some(entries))]);
                row.extend([maybe(sizes.entries), maybe(sizes.height), maybe(sizes.bytes), keys]);
                row.push(when(uses.map(|uses| uses.since())));
                rows.push(row);
            }
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests;
