//! \[EXTENSION\] Recovery's part in loads (RULES.md D533, D1143, D1146).
//! The groups of loads still open as a table was stored are kept or
//! dropped. A load's group record is taken as a row change of its own,
//! whose row is the group's first, and it is redone whole if it stands
//! (`Loading::redo_group`). Its rows' index entries are mended as a row's
//! are, a group at a time (RULES.md D1235). The entries of its rows,
//! decoded from its extent, are taken back. Then the entries of each row it
//! holds now are made, each index taking those it lacks at once
//! (`Index::insert_sorted`).

use super::changes::RowChange;
use super::{Analysis, take_back};
use crate::catalog::IndexDesc;
use crate::db::{Database, State};
use crate::error::Result;
use crate::log::Lsn;
use crate::log::record::GroupLoaded;
use crate::storage::RowId;
use crate::txn::{NO_TRANSACTION, TxId};

/// The change of the group `loaded`, logged at `lsn` by `tx`.
pub(super) fn change((lsn, tx): (Lsn, TxId), loaded: GroupLoaded) -> RowChange {
    let GroupLoaded { table, generation, first, last, extent } = loaded;
    RowChange { lsn, tx, table, generation, row: first, before: None, after: None, group: Some((last, extent)) }
}

impl State {
    /// Takes back every entry of each row of the group of `change`, whose
    /// record holds `extent`, under its key there, in each index `kept`
    /// chooses. It does as a row's change does with its images.
    pub(super) fn take_back_group(&self, change: &RowChange, extent: &[u8], kept: &impl Fn(&IndexDesc) -> bool) -> Result<()> {
        if self.catalog.table(&change.table).is_none() {
            return Ok(());
        }
        let indexes: Vec<_> = self.table_indexes(&change.table).into_iter().filter(|(ix, _)| kept(ix)).collect();
        let storage = self.storage_of(&change.table)?;
        let Some(loading) = storage.loading().filter(|_| !indexes.is_empty()) else { return Ok(()) };
        let rows = loading.extent_rows(extent)?;
        for (ix, partition) in &indexes {
            let Some(index) = self.mended_part(&ix.name)? else { continue };
            for (id, row) in &rows {
                if let Some(key) = ix.entry_of(row) {
                    take_back(&**index, &key, Self::entry_id(*partition, *id)?)?;
                }
            }
        }
        Ok(())
    }

    /// Makes the entry of each row of the group of `change`, through `last`,
    /// under its key now, in each index `kept` chooses, unless it is there.
    /// The entries an index lacks are added at once.
    pub(super) fn restore_group(&self, change: &RowChange, last: RowId, kept: &impl Fn(&IndexDesc) -> bool) -> Result<()> {
        let storage = self.storage_of(&change.table)?;
        let mut now = Vec::new();
        for id in change.row..=last {
            if let Some(row) = storage.get(NO_TRANSACTION, id)? {
                now.push((id, row));
            }
        }
        for (ix, partition) in self.table_indexes(&change.table).into_iter().filter(|(ix, _)| kept(ix)) {
            let Some(index) = self.mended_part(&ix.name)? else { continue };
            let mut lacked = Vec::new();
            for (id, row) in &now {
                let id = Self::entry_id(partition, *id)?;
                if let Some(key) = ix.entry_of(row).filter(|k| index.rows(k).is_ok_and(|ids| !ids.contains(&id))) {
                    lacked.push((key, id));
                }
            }
            index.insert_sorted(&lacked, false)?;
        }
        Ok(())
    }
}

impl Database {
    /// Keeps or drops each table's groups of loads open as it was stored
    /// (`Loading::recovered_loads`), by `analysis`.
    pub(super) fn settle_loads(&self, analysis: &Analysis) -> Result<()> {
        for storage in self.snapshot()?.storage.values() {
            let durable = storage.durable_through();
            storage.loading().map_or(Ok(()), |l| l.recovered_loads(&|tx| analysis.redoes(tx, durable)))?;
        }
        Ok(())
    }

    /// \[DESIGN\] RULES.md D1143. Reopened after a clean close to serve, the
    /// database keeps each table's groups of loads as committed, even those
    /// stored as made by a transaction still open. A clean close is taken
    /// with no transaction open, and a load rolled back takes its groups out
    /// of the directory. So each group stored is of a load that committed.
    pub(in crate::db) fn settle_closed_loads(&self, mode: super::super::files::Mode) -> Result<()> {
        if mode != super::super::files::Mode::Serve {
            return Ok(());
        }
        for storage in self.snapshot()?.storage.values() {
            storage.loading().map_or(Ok(()), |l| l.recovered_loads(&|_| false))?;
        }
        Ok(())
    }
}
