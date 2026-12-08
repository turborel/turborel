//! Replaying what recovery keeps beside rows (RULES.md D25, D79). The index
//! entries and large objects a checkpoint saw awaiting collection are taken
//! back or freed as recovery from that checkpoint ends. The objects of
//! large objects are kept as the log has them.

use super::{Definitions, Replaying, take_back};
use crate::catalog::{IndexDesc, QualifiedName};
use crate::db::Database;
use crate::error::Result;
use crate::index::Key;
use crate::log::Lsn;
use crate::log::record::Change;
use crate::storage::RowId;
use crate::txn::{Persistence, TxId};

impl Database {
    /// Replays `kept`, logged at `lsn` by `tx`, now. An object of a large
    /// object of a transaction whose definitions wait for its commit waits
    /// too, and is replayed after them, because its table may be one they
    /// make (RULES.md D33, D79).
    pub(super) fn kept_at(&self, (lsn, tx): (Lsn, TxId), kept: Change, replaying: &mut Replaying) -> Result<()> {
        if matches!(kept, Change::LobPut { .. }) && replaying.pending.contains_key(&tx) {
            replaying.lobs.entry(tx).or_default().push((lsn, kept));
            return Ok(());
        }
        self.replay_kept(lsn, kept, replaying)
    }

    /// Replays `change`, logged at `lsn`. It may be a stale index entry or
    /// large object, replayed only if of the checkpoint reopened from, as
    /// `definitions` says. An earlier checkpoint, or one not recorded, saw
    /// garbage the tables need not have now. Or it may be an object of a
    /// large object.
    pub(super) fn replay_kept(&self, lsn: Lsn, change: Change, replaying: &mut Replaying) -> Result<()> {
        let definitions = replaying.definitions;
        match change {
            Change::Stale { through, index, row, key } => {
                self.stale_entry((definitions, through), (&index, row, &Key(key)), &mut replaying.deferred)
            }
            Change::LobStale { through, table, ids } if of_image(definitions, through) => self.stale_lobs(&table, &ids),
            Change::LobPut { table, generation, id, body } => self.replay_lob(lsn, (&table, generation), id, &body),
            Change::Insert { .. }
            | Change::InsertRows { .. }
            | Change::GroupLoaded(_)
            | Change::Update { .. }
            | Change::Delete { .. }
            | Change::Commit { .. }
            | Change::Abort { .. }
            | Change::Prepared { .. }
            | Change::Checkpoint
            | Change::RestorePoint { .. }
            | Change::Forgotten { .. }
            | Change::RangeRestored { .. }
            | Change::StatementUndone { .. }
            | Change::Schema { .. }
            | Change::Defined { .. }
            | Change::Sequence { .. }
            | Change::CreateIndex { .. }
            | Change::AlterIndex { .. }
            | Change::DropIndex { .. }
            | Change::Drop { .. }
            | Change::AlterTable { .. }
            | Change::Setting { .. }
            | Change::User { .. }
            | Change::Owner { .. }
            | Change::RoleCreator { .. }
            | Change::UserLimits { .. }
            | Change::UserRole { .. }
            | Change::UserSignIn { .. }
            | Change::UserProtected { .. }
            | Change::UserStatementLog { .. }
            | Change::StatementLogged(_)
            | Change::Spatial(_)
            | Change::Reconfiguration { .. }
            | Change::Trained { .. }
            | Change::LobStale { .. }
            | Change::Linked { .. }
            | Change::Ranged(_) => Ok(()),
        }
    }

    /// Notes the objects `ids` of `table` stale, as the checkpoint
    /// reopened from saw them.
    fn stale_lobs(&self, table: &QualifiedName, ids: &[u64]) -> Result<()> {
        let st = self.snapshot()?;
        // A table dropped since has no large objects to note.
        if let Ok(storage) = st.storage_of(table) {
            storage.note_stale_lobs(ids)?;
        }
        Ok(())
    }

    /// The entry of `row` under `key` in index `name`, of a version the
    /// checkpoint holding every record before `through` saw awaiting
    /// collection. Recovery from that checkpoint takes it back. A database
    /// following from it mends it. Any other reading leaves it. One whose
    /// index's structure the log holds is put in `deferred`.
    fn stale_entry(
        &self,
        (definitions, through): (Definitions, Lsn),
        (name, row, key): (&str, RowId, &Key),
        deferred: &mut Vec<(String, RowId, Key)>,
    ) -> Result<()> {
        match definitions {
            Definitions::From(at) => {
                if at == through {
                    self.take_back_stale((name, row, key), deferred)
                } else {
                    Ok(())
                }
            }
            Definitions::Following(at) => {
                if at == through {
                    self.mend_stale(name, row, key)
                } else {
                    Ok(())
                }
            }
            Definitions::All => Ok(()),
        }
    }

    /// \[DESIGN\] RULES.md D57, D920. As `take_back_stale`, for a database
    /// following from the checkpoint. It meets the entry as it replays what
    /// came after, so a change of the row replayed before may have mended
    /// its entries under `key` already (`State::mend_indexes`). So the row's
    /// entries under `key` in index `name` are mended as that does. Every
    /// one is taken back, then the row's entry now is made again if its key
    /// is `key`.
    /// \[DESIGN\] (RULES.md D1584) Of an index whose structure the log
    /// holds, only the part taking the rows is mended, as the primary's
    /// records give the rest.
    fn mend_stale(&self, name: &str, row: RowId, key: &Key) -> Result<()> {
        let st = self.snapshot()?;
        let (Some(ix), Ok(Some(index))) = (st.catalog.index(name), st.mended_part(name)) else { return Ok(()) };
        take_back(&*index, key, row)?;
        st.restore_entry((&ix.table, row), &|d: &IndexDesc| d.name == name)
    }

    /// Takes back one entry of `row` under `key` in index `name`, if it is
    /// there. It is an entry of a version a checkpoint saw awaiting
    /// collection, a collection the crash lost. It runs before
    /// `mend_indexes`, which then sets right the rows recovery touched. An
    /// index to be built anew is built whatever it held.
    ///
    /// \[DESIGN\] (RULES.md D1584) An index whose structure the log holds
    /// numbers each change of it on from the last it applied, and the
    /// records after this one carry the changes made after the checkpoint,
    /// numbered so. A change made of it now would take their numbers, and
    /// they would then be passed over as held. So its entry is put in
    /// `deferred`, and taken back once every record is replayed
    /// (`take_back_deferred`).
    fn take_back_stale(&self, (name, row, key): (&str, RowId, &Key), deferred: &mut Vec<(String, RowId, Key)>) -> Result<()> {
        let st = self.snapshot()?;
        let Ok(index) = st.index_of(name) else { return Ok(()) };
        if index.logs_structure() {
            deferred.push((name.to_owned(), row, key.clone()));
            return Ok(());
        }
        if index.holds(key, row)? {
            index.remove(key, row)?;
        }
        Ok(())
    }

    /// Takes back each stale entry of `deferred`, as `take_back_stale`,
    /// every record replayed. An index dropped since has none.
    pub(super) fn take_back_deferred(&self, deferred: Vec<(String, RowId, Key)>) -> Result<()> {
        let st = self.snapshot()?;
        for (name, row, key) in deferred {
            let Ok(index) = st.index_of(&name) else { continue };
            if index.holds(&key, row)? {
                index.remove(&key, row)?;
            }
        }
        Ok(())
    }

    /// Keeps object `id` of `body` of a large object of `table`, logged at
    /// `lsn` while its storage was of `generation`, if its engine is
    /// recovered from the log and its pages may lack it, whether its
    /// transaction commits or not. The sweep at recovery's end frees what
    /// no row names (`TableStorage::recovered`).
    fn replay_lob(&self, lsn: Lsn, (table, generation): (&QualifiedName, u32), id: u64, body: &[u8]) -> Result<()> {
        let st = self.snapshot()?;
        if st.catalog.table(table).is_none_or(|t| t.generation != generation) {
            return Ok(());
        }
        let storage = st.storage_of(table)?;
        let lacks = match storage.capabilities().persistence {
            Persistence::Logged => lsn >= storage.durable_through(),
            Persistence::Forced => true,
            Persistence::External | Persistence::None => false,
        };
        if lacks { storage.apply_lob(id, body) } else { Ok(()) }
    }
}

/// Whether `definitions` reads from the checkpoint holding every record
/// before `through`.
fn of_image(definitions: Definitions, through: Lsn) -> bool {
    match definitions {
        Definitions::From(at) | Definitions::Following(at) => at == through,
        Definitions::All => false,
    }
}
