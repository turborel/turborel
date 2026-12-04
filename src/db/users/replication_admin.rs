//! \[EXTENSION\] REPLICATION_ADMIN, the predefined role whose holders change
//! the members of the group of replicas keeping the database and move its
//! primary, as the owner does (RULES.md D2950 to D2959). A holder is a user
//! to whom the role is granted, read from the role authorizations at each
//! statement, so a revoke takes the power from the holder's next statement
//! (RULES.md D2952). The owner holds the power without a grant.

use crate::catalog::REPLICATION_ADMIN;
use crate::db::{Database, Session, State};
use crate::error::{Code, Result, fail};

impl State {
    /// \[EXTENSION\] Whether `name` is a user holding REPLICATION_ADMIN
    /// (RULES.md D2952).
    pub(crate) fn replication_admin(&self, name: &str) -> bool {
        self.users.exists(name) && self.catalog.roles().holds_predefined(REPLICATION_ADMIN, name)
    }

    /// \[EXTENSION\] Whether `name` changes the group's members and moves
    /// its primary, as the owner or a holder of REPLICATION_ADMIN, so it
    /// sees the group in REPLICAS as the owner does (RULES.md D2952,
    /// D2955).
    pub(crate) fn administers_replication(&self, name: &str) -> bool {
        self.users.owner() == Some(name) || self.replication_admin(name)
    }
}

impl Database {
    /// \[EXTENSION\] Whether `name` is a user holding REPLICATION_ADMIN, the
    /// role the owner grants it to change the group's members and move its
    /// primary (RULES.md D2952).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn holds_replication_admin(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.replication_admin(name))
    }
}

impl Session {
    /// \[EXTENSION\] Checks that ALTER DATABASE REPLICATION MEMBERS, or
    /// PRIMARY TO if `primary`, may run (RULES.md D2952, D2953). It runs
    /// outside a transaction, by the owner or by a holder of
    /// REPLICATION_ADMIN, and PRIMARY TO by a holder of OPERATOR too
    /// (RULES.md D3002, D3010), each read from the definitions as the
    /// statement begins.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104, SQLSTATE 42T01, if a holder of
    /// OPERATOR runs MEMBERS (RULES.md D3004); -104 if the session's
    /// identifier is none of those that may run it.
    pub(in crate::db) fn as_replication_admin(&self, primary: bool) -> Result<()> {
        let what = "ALTER DATABASE REPLICATION";
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, format!("[EXTENSION] {what} runs outside a transaction: commit or roll back first"));
        }
        let (st, me) = (self.db.snapshot()?, self.auth().clone());
        if st.administers_replication(&me) || (primary && st.operator(&me)) {
            return Ok(());
        }
        if let Some(refused) = st.operator_refused(&me, "ALTER DATABASE REPLICATION MEMBERS") {
            return Err(refused);
        }
        let (who, verb, none) = if primary {
            ("the database's owner, a holder of REPLICATION_ADMIN and a holder of OPERATOR", " PRIMARY TO", "none of them")
        } else {
            ("the database's owner and a holder of REPLICATION_ADMIN", "", "neither")
        };
        fail(Code::Privilege, format!("[EXTENSION] only {who} run {what}{verb}, and {me} is {none}"))
    }
}
