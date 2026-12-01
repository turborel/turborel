//! \[EXTENSION\] The nearest read of a partitioned table (RULES.md D156).
//! Each partition the read's condition admits has a nearest read of its
//! own index, each giving its first rows by distance, and the reads are
//! appended.
//! The sort over them compares the exact measures of every candidate, so
//! the first rows of all are the first of the partitions' first rows. A
//! partition with no index that serves the read leaves the read to a scan
//! and a sort.

use super::super::{PhysicalPlanner, Plan};
use super::{NearestRead, Scanned};
use crate::index::NearestQuery;
use crate::logical::split_and;

impl PhysicalPlanner<'_> {
    /// The nearest reads `read` makes, its index chosen of `column` for
    /// `query`. It reads its table, or each partition of it its condition
    /// admits, appended. It is none if a table has no index that serves it.
    pub(super) fn nearest_reads(&self, read: &NearestRead, column: usize, query: &NearestQuery) -> Option<Plan> {
        let tables = if self.db.catalog.partitioning().is_partitioned(&read.table) {
            if read.located {
                return None;
            }
            let mut conds = Vec::new();
            if let Some(c) = &read.condition {
                split_and(c.clone(), &mut conds);
            }
            self.db.admitted(&read.table, &conds)
        } else {
            vec![read.table.clone()]
        };
        let mut reads = Vec::new();
        for table in &tables {
            let desc = self.db.catalog.table(table)?;
            let scanned = Scanned { table, needed: &read.columns, condition: read.condition.as_ref() };
            let ((index, position), approximate, cost) = self.nearest_index((&scanned, desc), column, query, read.first)?;
            let one = NearestRead {
                table: table.clone(),
                index: index.name.clone(),
                position,
                method: index.method.clone(),
                approximate,
                cost,
                rows: self.table_rows(table).unwrap_or(read.rows),
                cut: crate::index::nearest_cut_of(&index, position),
                ..read.clone()
            };
            reads.push(Plan::Nearest(Box::new(one)));
        }
        reads.into_iter().rev().reduce(|after, one| {
            let est = Plan::summed(&one, &after);
            Plan::Append { left: Box::new(one), right: Box::new(after), est }
        })
    }
}
