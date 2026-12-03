//! \[DESIGN\] The parts a fill's versions are cut into (RULES.md D1520,
//! D1524). A table's are the morsels its engine splits them into
//! (`TableStorage::split_versions`), or the whole table if it cannot split
//! them. A global index's are each partition's in turn, so the partitions
//! are parts too (RULES.md D157). Read in their order, one after another,
//! the parts give each version once, as one thread's read would.

use std::iter;
use std::sync::Arc;

use super::State;
use crate::catalog::{IndexDesc, QualifiedName, is_global_index};
use crate::db::partitions::global::packed;
use crate::error::{Code, Result, SqlError};
use crate::index::Key;
use crate::physical::{Telling, Watch};
use crate::storage::{RowId, Rows, Split, TableStorage};
use crate::txn::{Stop, Timestamp};

/// Where a part's versions are.
enum Source {
    /// A morsel of a table's split.
    Morsel(Arc<dyn Split>, usize),
    /// The whole of a table that cannot split its versions.
    Whole(Arc<dyn TableStorage>),
}

/// A part, and the partition whose number its row ids are packed with,
/// of a global index.
struct Part {
    source: Source,
    partition: Option<u64>,
}

/// \[DESIGN\] A fill's versions cut into parts, and what each part's
/// entries are made by.
pub(super) struct Parts {
    cut: Vec<Part>,
    /// The rows of the tables read, as their engines count them.
    rows: usize,
    ix: IndexDesc,
    reads: Vec<usize>,
    /// The horizon and the snapshot the versions are read as of.
    within: (Timestamp, Timestamp),
    pub(super) stop: Option<Arc<Stop>>,
    /// \[EXTENSION\] The count of the rows its workers read, for the
    /// build's progress (RULES.md D2643).
    pub(super) watch: Watch,
}

impl Parts {
    /// The parts of `ix`'s versions as of `as_of`, morsels of about `rows`
    /// rows each, each entry checked against `stop` as it is made. Of a
    /// table that is not a global index's, the fill is first noted as
    /// counting every commit through the snapshot (RULES.md D443).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the table or a partition has no storage, or the
    /// table no lock.
    pub(super) fn of(st: &State, ix: &IndexDesc, as_of: Timestamp, (rows, stop): (usize, Option<Arc<Stop>>)) -> Result<Parts> {
        let mut tables: Vec<(QualifiedName, Option<u64>)> = Vec::new();
        if is_global_index(&ix.name) {
            let p = st.catalog.partitioning();
            for leaf in p.leaves(&ix.table) {
                if let Some(id) = p.of(&leaf).filter(|_| !p.is_partitioned(&leaf)).map(|o| o.id) {
                    tables.push((leaf, Some(id)));
                }
            }
        } else {
            // [DESIGN] RULES.md D443. No version it counts shares an entry.
            // With no snapshot given, the table's writers are kept out, and
            // every commit through the latest commit timestamp is counted.
            // A later commit's timestamp is compared with that, never with
            // an id, because ids run ahead of timestamps (D844).
            let through = if as_of == Timestamp::MAX { st.tx.latest_commit() } else { as_of };
            st.lock_of(&ix.table)?.filled(&ix.name, through);
            tables.push((ix.table.clone(), None));
        }
        let within = (st.tx.horizon(), as_of);
        let mut parts = Parts { cut: Vec::new(), rows: 0, ix: ix.clone(), reads: ix.reads(), within, stop, watch: Watch::default() };
        for (table, partition) in tables {
            parts.cut(Arc::clone(st.storage_of(&table)?), partition, rows);
        }
        Ok(parts)
    }

    /// Adds the parts of `storage`'s versions, morsels of about `rows` rows.
    fn cut(&mut self, storage: Arc<dyn TableStorage>, partition: Option<u64>, rows: usize) {
        self.rows = self.rows.saturating_add(storage.row_count());
        let (horizon, as_of) = self.within;
        match Arc::clone(&storage).split_versions(horizon, as_of, &self.reads, rows) {
            Some(split) => {
                for n in 0..split.morsels() {
                    self.cut.push(Part { source: Source::Morsel(Arc::clone(&split), n), partition });
                }
            }
            None => self.cut.push(Part { source: Source::Whole(storage), partition }),
        }
    }

    /// How many parts there are.
    pub(super) fn len(&self) -> usize {
        self.cut.len()
    }

    /// The rows of the tables read, as their engines count them.
    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    /// The versions of part `n`, each with its row id as the index names
    /// it. None past the last part.
    fn versions(&self, n: usize) -> Rows {
        let Some(part) = self.cut.get(n) else { return Box::new(iter::empty()) };
        let (horizon, as_of) = self.within;
        let rows = match &part.source {
            Source::Morsel(split, m) => split.morsel(*m),
            Source::Whole(storage) => Arc::clone(storage).versions(horizon, as_of, &self.reads),
        };
        // [EXTENSION] A global index names a row by its partition too (RULES.md D157).
        match part.partition {
            None => rows,
            Some(id) => Box::new(rows.map(move |read| read.and_then(|(row, values)| Ok((packed(id, row)?, values))))),
        }
    }

    /// The entries of part `n`, keyed as the index says, those of keys it
    /// does not hold left out. Each looks first at the stop, if any. Each
    /// version read is counted as a row of the build's progress, told by
    /// batch on the thread reading it.
    pub(super) fn entries(&self, n: usize) -> impl Iterator<Item = Result<(Key, RowId)>> + '_ {
        let mut telling = Telling::of(&self.watch);
        self.versions(n).filter_map(move |read| {
            telling.add(1);
            let keyed = self.checked().and(read).and_then(|(id, row)| {
                let key = self
                    .ix
                    .key_of(&row)
                    .ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] a row of {} is shorter than an index", self.ix.table)))?;
                Ok((key, id))
            });
            match keyed {
                Ok((key, id)) => self.ix.holds(&key).then_some(Ok((key, id))),
                Err(e) => Some(Err(e)),
            }
        })
    }

    /// Whether the statement asking goes on.
    ///
    /// # Errors
    ///
    /// SQLCODE -920 if it was canceled, or ran past its deadline.
    pub(super) fn checked(&self) -> Result<()> {
        self.stop.as_ref().map_or(Ok(()), |stop| stop.check())
    }
}
