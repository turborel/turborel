//! \[DESIGN\] What a server observes of a session and its database for the
//! session's client (RULES.md D190, D194). The client is told of the
//! session's current authorization identifier and the settings it set for
//! itself as they change. A completion carries the rows its last statement
//! changed and the identity values it generated (D197, D198). A replica's
//! session waits for the log position the database has applied before it
//! reads. A database its node's operator holds REFUSED turns its clients
//! away (RULES.md D2486).

use super::{Database, Session};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::settings::{DATABASE_HOLD_MESSAGE, HOLD_REFUSED};
use crate::txn::Held;
use crate::value::Value;

impl Session {
    /// [ISO/IEC 9075:1992 §4.30] Its current authorization identifier, as
    /// SET SESSION AUTHORIZATION left it.
    pub fn current_authorization(&self) -> String {
        self.auth().clone()
    }

    /// [ISO/IEC 9075:1992 §18.1 GR1e] The rows its last statement but GET
    /// DIAGNOSTICS inserted, updated, deleted or merged, as ROW_COUNT
    /// gives them. It is 0 of a statement of another kind (RULES.md D197).
    pub fn row_count(&self) -> usize {
        self.rows_affected()
    }

    /// \[DESIGN\] The values its last INSERT generated for its table's
    /// identity column, in the order of its rows. There are none of another
    /// statement, or of an INSERT that gave the column its values (RULES.md
    /// D198).
    pub fn generated(&self) -> Vec<Value> {
        self.generated_identities()
    }

    /// The settings it set for itself (RULES.md D36), each its name and its
    /// value, in the order set. There are none of a session that set none.
    pub fn own_settings(&self) -> Vec<(String, Value)> {
        let own = self.own.borrow();
        if own.is_empty() {
            return Vec::new();
        }
        let Ok(st) = self.own_snapshot() else { return Vec::new() };
        own.values().filter_map(|(key, value)| Some((st.settings.definition(*key)?.name.clone(), value.clone()))).collect()
    }

    /// \[DESIGN\] Whether its database takes changes now (RULES.md D57,
    /// D190, D1484). It does when serving, as a database alone does and a
    /// group's primary. It does not when following a log another replica
    /// writes, deposed or retired, nor while DATABASE.READ_ONLY is ON. A
    /// database closed takes none.
    pub fn takes_changes(&self) -> bool {
        self.own_snapshot().is_ok_and(|st| st.tx.held().is_none() && !st.is_read_only())
    }

    /// \[DESIGN\] Whether its current authorization identifier is its
    /// database's owner (RULES.md D43, D190).
    pub fn is_owner(&self) -> bool {
        self.own_snapshot().is_ok_and(|st| st.users.owner() == Some(self.auth().as_str()))
    }

    /// \[DESIGN\] Whether its current authorization identifier sees what
    /// every session runs (RULES.md D520). That is its database's owner, or
    /// a user the role MONITOR the owner created is applicable to. A server lets
    /// such a user attach a debugger to any connection's session (D1031).
    pub fn may_monitor(&self) -> bool {
        self.own_snapshot().is_ok_and(|st| crate::system::may_monitor(&st, self.auth().as_str()))
    }

    /// \[EXTENSION\] The refusal of its client while its node's
    /// DATABASE.HOLD is REFUSED, SQLSTATE 08T01, told DATABASE.HOLD_MESSAGE
    /// as the operator wrote it, if not empty (RULES.md D2486). A user
    /// granted the role BACKUP the owner created is not refused, so backups
    /// go on, nor is any while the hold is otherwise. The owner is refused,
    /// though it holds the role it created. A server asks it as a client
    /// logs in and before each request after.
    pub fn held_out(&self) -> Option<SqlError> {
        let (st, auth) = (self.own_snapshot().ok()?, self.auth());
        let backer = st.users.owner() != Some(auth.as_str()) && crate::system::granted_well_known(&st, &auth, crate::system::BACKUP);
        let refused = st.hold() == Some(HOLD_REFUSED) && !backer;
        refused.then(|| held_out(st.settings.word(DATABASE_HOLD_MESSAGE)))
    }

    /// \[DESIGN\] Whether its database's owner created the role `role`, as
    /// MONITOR or BACKUP must be to give anything (RULES.md D520, D2481).
    pub fn owner_made_role(&self, role: &str) -> bool {
        self.own_snapshot().is_ok_and(|st| crate::system::owner_made(&st, role))
    }
}

impl Database {
    /// \[DESIGN\] The log position whose commit a session of it reads
    /// (RULES.md D194). Of a database following its replica group's log it
    /// is the highest at or before which every commit it applied is read,
    /// the last it replayed unless a commit applied is past its covered
    /// timestamp (RULES.md D1504). Of one serving it is the end of its log,
    /// every commit in it applied. It is none of a database with no log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn applied_position(&self) -> Result<Option<u64>> {
        let st = self.snapshot()?;
        if matches!(st.tx.held(), Some(Held::Following)) {
            return Ok(Some(st.tx.covered_position().0));
        }
        Ok(st.log.as_ref().map(|log| log.end().0))
    }
}

/// \[EXTENSION\] The refusal of a client of a database its operator holds,
/// told `told` as written, or that it is held if `told` is empty (RULES.md
/// D2486).
fn held_out(told: &str) -> SqlError {
    let msg = if told.is_empty() { "the database is held by its operator, and takes no connection" } else { told };
    SqlError::new(Code::Connection, format!("[EXTENSION] {msg}")).with_state(SqlState::REFUSED_NOT_RETRIED)
}
