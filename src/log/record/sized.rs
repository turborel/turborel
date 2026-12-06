//! \[DESIGN\] (RULES.md D30) The rows a log record carries, their sizes
//! checked once before it is encoded (`codec::sized`), so `Record::encode`
//! stays infallible and cuts no count.

use super::{Change, Ranged, Record};
use crate::bytes::fits;
use crate::error::Result;
use crate::value::codec::sized;

impl Record {
    /// Checks the sizes of the rows and values its change carries, as
    /// `codec::sized` checks a row.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a count or length of them is past what a stored
    /// `u32` holds.
    pub fn sized(&self) -> Result<()> {
        match &self.change {
            Change::Insert { after: row, .. } | Change::Delete { before: row, .. } | Change::Stale { key: row, .. } => sized(row),
            Change::Update { before, after, .. } => sized(before).and_then(|()| sized(after)),
            Change::InsertRows { rows, .. } => {
                fits(rows.len(), "a record's rows")?;
                rows.iter().try_for_each(|(_, row)| sized(row))
            }
            Change::Setting { value, .. } => value.as_ref().map_or(Ok(()), |v| sized(std::slice::from_ref(v))),
            Change::Trained { state, .. } => fits(state.len(), "an index's trained state"),
            Change::Linked { deltas, .. } => fits(deltas.len(), "an index's changes of structure"),
            Change::Ranged(Ranged::Adopted(catalog)) => fits(catalog.len(), "a catalog a range took"),
            Change::StatementLogged(entry) => fits(entry.text.len(), "a statement's text in its user's log"),
            Change::GroupLoaded(_)
            | Change::Commit { .. }
            | Change::RestorePoint { .. }
            | Change::RangeRestored { .. }
            | Change::Abort { .. }
            | Change::Prepared { .. }
            | Change::Forgotten { .. }
            | Change::Checkpoint
            | Change::StatementUndone { .. }
            | Change::LobPut { .. }
            | Change::LobStale { .. }
            | Change::Schema { .. }
            | Change::Defined { .. }
            | Change::Sequence { .. }
            | Change::CreateIndex { .. }
            | Change::AlterIndex { .. }
            | Change::DropIndex { .. }
            | Change::Owner { .. }
            | Change::Reconfiguration { .. }
            | Change::Drop { .. }
            | Change::AlterTable { .. }
            | Change::User { .. }
            | Change::RoleCreator { .. }
            | Change::UserLimits { .. }
            | Change::UserRole { .. }
            | Change::UserSignIn { .. }
            | Change::UserProtected { .. }
            | Change::UserStatementLog { .. }
            | Change::Spatial(_)
            | Change::Ranged(Ranged::Bounds(_)) => Ok(()),
        }
    }
}
