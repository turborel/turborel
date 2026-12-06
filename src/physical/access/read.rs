//! \[DESIGN\] The read of a table a filter is of, its access path. The
//! conjuncts of the filter choose its path, an index of any method among
//! them, whether or not one of them can raise an error. A probe leaves out
//! rows its own conjuncts are not true of, and the others need not be
//! evaluated on them (RULES.md D15). Every conjunct but those the index
//! answers, which raise none, is the path's filter, evaluated on each row
//! the path gives.

use super::super::{Built, PhysicalPlanner, Plan, TableRead};
use super::{Filtered, Keyed, filtered, predicate, scans, xml};
use crate::index::Probe;
use crate::logical::{Cond, LogicalPlan, SortKey, split_and};
use crate::physical::estimate::Known;
use crate::storage::{TableStorage, cost_of};

impl PhysicalPlanner<'_> {
    /// The read of the table `cond` filters, if `input` is the table's
    /// scan, told the columns the node above the filter reads, `above`, if
    /// known. It is none of another input.
    pub(in crate::physical) fn filtered_read(
        &self,
        cond: &Cond,
        input: &LogicalPlan,
        (want, above): (&[SortKey], Option<&[usize]>),
    ) -> Option<Built> {
        let LogicalPlan::Scan { table, names, needed, located } = input else { return None };
        let mut conds = Vec::new();
        split_and(cond.clone(), &mut conds);
        let read = TableRead { table, shown: self.showing(names), needed, located: *located, above };
        Some(self.access(read, conds, want))
    }

    /// The table of `storage` read by its cheapest path, under a filter of
    /// the conjuncts of `conds` it does not answer, in the order `want`
    /// asks if it can give it.
    pub(super) fn read_by(&self, read: TableRead<'_>, mut conds: Vec<Cond>, want: &[SortKey], storage: &dyn TableStorage) -> Built {
        let rows = storage.row_count();
        // An implied filter is no condition of the rows read (RULES.md D106).
        // An index may find them by it, and no row is checked by it.
        let (implied, kept): (Vec<Cond>, Vec<Cond>) = conds.into_iter().partition(xml::implied);
        conds = kept;
        let best = self.best_path(read, (&conds, &implied), want);
        // [EXTENSION] A table whose rows lie on other ranges too is read in
        // the order of its primary key alone, as its ranges give their rows
        // in the order of their keys (RULES.md D3774).
        let in_order = best.ordered
            && (!crate::exec::reach::table_reaches(self.db, read.table)
                || self.db.catalog.table(read.table).is_some_and(|d| primary_order(d, &best)));
        // A scan's filter keeps its share of the table's rows, but no more
        // than the scan reads, the rows its zones or chunks may match.
        let (plan, (found, most)) = match best.index {
            None => {
                let order = best.order;
                let (columns, backward) = (read.needed.to_vec(), best.reverse);
                let plan = Plan::SeqScan {
                    watch: crate::physical::Watch::default(),
                    table: read.table.clone(),
                    columns,
                    rows,
                    cost: best.cost,
                    order,
                    backward,
                    most: None,
                    located: read.located,
                };
                (plan, (cost_of(rows), best.est))
            }
            Some(mut probed) => {
                let (named, keyed) = (predicate::named(&probed.probes), Keyed::of_read(self.db, read));
                let answered = probed.answered(&mut conds);
                // A function lookup is priced as of every row; an XML lookup by
                // its index's count. A lookup that decides its call of each
                // entry has taken the call from the filter (RULES.md D85), so
                // what the filter keeps is a share of the rows it finds.
                let decided = probed.decided.as_ref().is_some_and(|d| d.cond.is_some());
                let function = named && !decided && !matches!(probed.probes.first(), Some(Probe::Xml(_)));
                let found = if function { cost_of(rows) } else { best.est };
                (scans::index_scans(keyed.read(read), probed, answered, (best.est, best.cost, best.reverse)), (found, best.est))
            }
        };
        let (cost, stats) = (self.weights(), self.statistics(read.table));
        let known = Known { stats: stats.as_deref(), cost: &cost };
        let with = Filtered { shown: read.shown, known, ordered: in_order, read: found, most, note: &best.note, windowed: best.windowed };
        filtered(plan, conds, &with)
    }
}

/// \[EXTENSION\] Whether `best` reads the rows of `desc` in the order of
/// its primary key: by its primary key's index, or a scan in the order of
/// a prefix of its columns.
fn primary_order(desc: &crate::catalog::TableDesc, best: &super::Path) -> bool {
    let Some(primary) = desc.primary_key() else { return false };
    match &best.index {
        Some(probed) => probed.columns.as_slice() == primary,
        None => primary.starts_with(&best.order),
    }
}
