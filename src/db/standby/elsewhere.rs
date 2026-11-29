//! \[DESIGN\] The tables a replicated database holds none of (RULES.md
//! D57). They are those that keep state outside its directory and log
//! (`TableStorage::kept_elsewhere`), as a plug-in's engine keeps its rows
//! in its program's care. Replication carries the log and the durable
//! files the file manager knows, and a state transfer installs those
//! alone. A replica that installed one would hold none of such a table's
//! state, and diverge. No engine gives its state to an export, so such a
//! table is refused as it is made in a database a group keeps the log of
//! (`State::table_storage`). While one exists, the database is not opened
//! to follow, given a group's records, promoted or exported. Each refusal
//! is SQLCODE -900, SQLSTATE TBR02.

use super::super::{Database, State};
use crate::catalog::{QualifiedName, TableDesc};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::storage::TableStorage;
use crate::sync::lock_builtin;

/// The refusal of table `table`, of engine `engine`, as `why` says.
fn refused(table: &QualifiedName, engine: &str, why: &str) -> SqlError {
    SqlError::new(
        Code::Unsupported,
        format!(
            "[DESIGN] RULES.md D57: table {table} of engine {engine} keeps its state outside the database's directory and log, which no state transfer carries, so {why}"
        ),
    )
    .with_state(SqlState::KEPT_ELSEWHERE)
}

impl State {
    /// Whether a group keeps its log (`Following::replicated`).
    pub(in crate::db) fn replicated(&self) -> bool {
        lock_builtin(&self.tx.following).replicated
    }

    /// Refuses `storage`, made new for table `desc`, if it keeps state
    /// elsewhere and the database is replicated. It is discarded first, as
    /// no table holds it.
    ///
    /// # Errors
    ///
    /// SQLCODE -900, SQLSTATE TBR02, if refused.
    pub(in crate::db) fn refuse_made_elsewhere(&self, desc: &TableDesc, storage: &dyn TableStorage) -> Result<()> {
        if storage.kept_elsewhere() && self.replicated() {
            storage.discard();
            return Err(refused(&desc.name, &desc.engine, "a replicated database makes none"));
        }
        Ok(())
    }

    /// Refuses what replication would do of it, `what` the database would
    /// be, while it holds a table keeping state elsewhere. The first such
    /// by name is cited.
    ///
    /// # Errors
    ///
    /// SQLCODE -900, SQLSTATE TBR02, if it holds one.
    pub(in crate::db) fn refuse_kept_elsewhere(&self, what: &str) -> Result<()> {
        let kept = self.storage.iter().filter(|(_, s)| s.kept_elsewhere()).map(|(name, _)| &**name).min();
        let Some(table) = kept else { return Ok(()) };
        let engine = self.catalog.table(table).map_or("", |d| d.engine.as_str());
        Err(refused(table, engine, &format!("the database is not {what} while it exists")))
    }
}

impl Database {
    /// Joins a group keeping its log, `what` the database would be. It is
    /// refused while it holds a table keeping state elsewhere, and else is
    /// replicated from now on.
    ///
    /// # Errors
    ///
    /// SQLCODE -900, SQLSTATE TBR02, if it holds one; -910 if it is closed.
    pub(in crate::db) fn join_group(&self, what: &str) -> Result<()> {
        let st = self.snapshot()?;
        // None is made once it is, so it is looked for once.
        if st.replicated() {
            return Ok(());
        }
        st.refuse_kept_elsewhere(what)?;
        lock_builtin(&st.tx.following).replicated = true;
        Ok(())
    }
}
