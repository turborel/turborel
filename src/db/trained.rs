//! \[DESIGN\] (RULES.md D1580) What an index trains, logged. An index that
//! trains, as an IVF index trains its centroids, does it apart on each
//! member of a replica group, and the members would train apart, as what
//! they sample follows the order their entries came in. So only the
//! database taking changes trains. As maintenance does each index's work,
//! and as an index is built, what it trained of its own is logged and
//! synced as a record outside any transaction (`Change::Trained`), and the
//! index is told so. A database following another replica's log trains
//! nothing of its own. Its indexes are told so whenever it begins or stops
//! following, and as each is made. Each takes the state its primary's copy
//! logged as the record is replayed, in log order, and recovery replays the
//! record alike. A database with no log logs nothing, and its indexes are
//! told what they trained is held.

use std::sync::Arc;

use super::{Database, State};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::index::Index;
use crate::log::record::{Change, Record};
use crate::txn::NO_TRANSACTION;

impl State {
    /// Logs what `index`, named `name`, trained of its own that the log does
    /// not hold yet, if anything, and tells it the log holds it. It says
    /// whether it logged a record.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 if the database takes no change. The log's, appending
    /// or syncing the record. The index is told nothing then, so it is
    /// logged later.
    pub(super) fn log_trained(&self, name: &str, index: &dyn Index) -> Result<bool> {
        let Some((generation, state)) = index.trained() else { return Ok(false) };
        let Some(log) = &self.log else {
            index.logged(generation);
            return Ok(false);
        };
        self.tx.taking_changes()?;
        let record = Record { tx: NO_TRANSACTION, change: Change::Trained { index: name.to_owned(), state } };
        record.sized()?;
        let lsn = log.append(&record.encode())?;
        self.tx.sync(&**log, lsn)?;
        index.logged(generation);
        Ok(true)
    }

    /// Logs what each index of `table` trained of its own, as `log_trained`.
    ///
    /// # Errors
    ///
    /// As `log_trained`, the first; the others are logged still.
    pub(super) fn log_trained_of(&self, table: &QualifiedName) -> Result<()> {
        self.log_trained_in(&self.named_indexes_of(table))
    }

    /// Logs what each of `indexes`, found by `named_indexes_of`, trained of
    /// its own, as `log_trained`. Maintenance finds a table's indexes once
    /// for its pass and gives them here.
    ///
    /// # Errors
    ///
    /// As `log_trained`, the first; the others are logged still.
    pub(super) fn log_trained_in(&self, indexes: &[(&str, &Arc<dyn Index>)]) -> Result<()> {
        let mut failed = None;
        for (name, index) in indexes {
            if let Err(e) = self.log_trained(name, &***index) {
                failed = failed.or(Some(e));
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Logs what the indexes of `table` trained as one was built, after its
    /// definition. A failure leaves it to maintenance, which the table is
    /// noted for, since the index stands built.
    pub(super) fn log_built(&self, table: &QualifiedName) {
        if self.log_trained_of(table).is_err() {
            self.tx.note_maintenance(table);
        }
    }

    /// The indexes of `table` the state has, each with its name, borrowed
    /// from the state, so finding them copies no name.
    pub(super) fn named_indexes_of(&self, table: &QualifiedName) -> Vec<(&str, &Arc<dyn Index>)> {
        let found = self.catalog.indexes(table).into_iter().filter_map(|ix| self.indexes.get_key_value(ix.name.as_str()));
        found.map(|(name, index)| (name.as_str(), index)).collect()
    }

    /// Tells each index whether the database follows a log another replica
    /// writes, or otherwise takes no change, so trains nothing.
    pub(super) fn follow_all(&self, following: bool) {
        for index in self.indexes.values() {
            index.follow(following);
        }
    }

    /// Whether the database takes no change, so its indexes train nothing.
    pub(super) fn holding(&self) -> bool {
        self.tx.held().is_some()
    }

    /// Has index `name` take `state`, what its copy on the primary trained,
    /// as the log replays it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index. The index's, taking it.
    pub(super) fn train_index(&self, name: &str, state: &[u8]) -> Result<()> {
        self.index_of(name)?.train_as(state)
    }
}

impl Database {
    /// Tells each index of the database now whether it follows a log, as
    /// `State::follow_all`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(super) fn follow_indexes(&self, following: bool) -> Result<()> {
        self.snapshot()?.follow_all(following);
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1580) What index `name` trained, as the log
    /// holds it, and the rows of each of its lists, ascending, for a test
    /// to compare across copies. None for an index that trains nothing.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index; the index's errors.
    #[cfg(feature = "test-hooks")]
    pub fn index_lists(&self, name: &str) -> Result<Option<crate::index::Listed>> {
        self.snapshot()?.index_of(name)?.listed()
    }
}
