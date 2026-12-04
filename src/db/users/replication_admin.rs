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
    /// \[EXTENSION\] Checks that `what`, ALTER DATABASE REPLICATION MEMBERS
    /// or PRIMARY TO, may run (RULES.md D2952, D2953). It runs outside a
    /// transaction, by the owner or by a holder of REPLICATION_ADMIN, read
    /// from the definitions as the statement begins.
    ///
    /// # Errors
    ///
    /// SQLCODE -917 in a transaction; -104 if the session's identifier is
    /// neither the owner's nor a holder's.
    pub(in crate::db) fn as_replication_admin(&self, what: &str) -> Result<()> {
        if self.inner.borrow().tx.is_some() {
            return fail(Code::TransactionState, format!("[EXTENSION] {what} runs outside a transaction: commit or roll back first"));
        }
        let me = self.auth().clone();
        if self.db.snapshot()?.administers_replication(&me) {
            return Ok(());
        }
        fail(
            Code::Privilege,
            format!("[EXTENSION] only the database's owner and a holder of REPLICATION_ADMIN run {what}, and {me} is neither"),
        )
    }
}
