//! \[EXTENSION\] The connections of a server that serves the database
//! (RULES.md D42), as SQL reaches them by END CONNECTION and CANCEL
//! CONNECTION (`parser/served.rs`), run by the database's owner. The
//! database knows nothing of a server. One serving it registers what ends
//! and cancels its connections, `ServedConnections`, an extension point.
//! With none registered, no connection is served. A server of several
//! databases registers what opens and closes them with its default
//! (`served/databases.rs`, RULES.md D1552).

mod databases;

use std::sync::Arc;

pub use databases::ServedDatabases;

use super::users::{Act, Asker, not_managed};
use super::{Completion, Database, Session};
use crate::ast::ServedStatement;
use crate::diagnostics::{Event, Extension};
use crate::error::{Code, Result, SqlError, SqlState, fail};
use crate::sync::{read, write};

/// \[EXTENSION\] What ends a server's connections, or cancels what they
/// run, by their IDs in INFORMATION_SCHEMA.CONNECTIONS. It is an extension
/// point (RULES.md D42), registered by the server that serves the database.
///
/// The contract (RULES.md R-SAFE-3) is this. `end` and `cancel` return at
/// once, false if no connection of `id` is served, and wait for nothing.
/// What they ask is done on the connection's own time. `end` cancels what
/// the connection runs, then closes it, its session rolled back. `cancel`
/// cancels the statement it runs, if one runs (RULES.md D44), and its
/// session goes on. Neither calls back into the database (R-ERR-4).
pub trait ServedConnections: Send + Sync {
    /// Its name, for diagnostics.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// Ends the connection `id`; false if none of `id` is served.
    fn end(&self, id: u64) -> bool;
    /// Cancels what the connection `id` runs; false if none of `id` is
    /// served.
    fn cancel(&self, id: u64) -> bool;
    /// \[EXTENSION\] The user of the connection `id`: none if none of `id`
    /// is served, and none within if it is still logging in. So a holder
    /// of USER_ADMIN ends the connections of the users it manages alone
    /// (RULES.md D2746). By default it tells of none, and a holder then
    /// ends no connection.
    fn user_of(&self, id: u64) -> Option<Option<String>> {
        let _ = id;
        None
    }
}

impl Database {
    /// \[EXTENSION\] Sets what ends and cancels the connections of the
    /// server that serves the database, in place of any set before. Its
    /// settings are declared and told it (`Configurable`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a setting it declares is refused (RULES.md D36), or
    /// the database is closed.
    pub fn set_served_connections(&self, served: Box<dyn ServedConnections>) -> Result<()> {
        let served: Arc<dyn ServedConnections> = Arc::from(served);
        self.declare_plugin(served.name(), served.configurable())?;
        *write(self.served_slot())? = Some(Arc::clone(&served));
        self.emit(&Event::Registered { kind: Extension::ServedConnections, name: served.name().to_owned() });
        self.tell_plugin(served.configurable())
    }

    /// What ends and cancels the served connections, if it was set.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned (RULES.md R-ERR-4).
    pub(super) fn served_connections(&self) -> Result<Option<Arc<dyn ServedConnections>>> {
        Ok(read(self.served_slot())?.clone())
    }
}

impl Session {
    /// \[EXTENSION\] Runs `stmt`, by the database's owner only, in a
    /// transaction or not, as it changes no definition and is not logged.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if the session's identifier is not the owner's;
    /// SQLSTATE 08003 if no connection of the ID is served.
    pub(super) fn served_statement(&self, stmt: &ServedStatement) -> Result<Completion> {
        let (what, (id, at)) = match stmt {
            ServedStatement::End { id } => ("END CONNECTION", *id),
            ServedStatement::Cancel { id } => ("CANCEL CONNECTION", *id),
            ServedStatement::Open { name, at } => return self.served_database((name, *at), true),
            ServedStatement::Close { name, at } => return self.served_database((name, *at), false),
        };
        let served = self.db.served_connections()?;
        self.served_by_manager(what, served.as_deref().and_then(|s| s.user_of(id)))?;
        let end = matches!(stmt, ServedStatement::End { .. });
        let done = served.is_some_and(|s| if end { s.end(id) } else { s.cancel(id) });
        if !done {
            let msg = format!("[EXTENSION] no connection {id} is served");
            return Err(SqlError::at(Code::Connection, at, msg).with_state(SqlState::CONNECTION_DOES_NOT_EXIST));
        }
        Ok(Completion::Success)
    }

    /// \[EXTENSION\] Checks that `what`, a statement of what a server
    /// serves, is run by the database's owner.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if the session's identifier is not the owner's, or the
    /// database has none.
    fn served_by_owner(&self, what: &str) -> Result<()> {
        if self.db.owner()?.as_deref() != Some(self.auth().as_str()) {
            return fail(Code::Privilege, format!("[EXTENSION] only the database's owner runs {what}, and {} is not it", self.auth()));
        }
        Ok(())
    }

    /// \[EXTENSION\] Checks that `what`, END or CANCEL CONNECTION of a
    /// connection of the user `user`, is run by the owner, or by a holder
    /// of USER_ADMIN that manages the user (RULES.md D2746). A connection
    /// not served is left to be told so, and one still logging in has no
    /// user a holder manages.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if the session's identifier is neither the owner's nor
    /// a holder's; -104, SQLSTATE 42T01, if it is a holder's and the user
    /// is not one it manages.
    fn served_by_manager(&self, what: &str, user: Option<Option<String>>) -> Result<()> {
        let st = self.db.snapshot()?;
        let me = self.auth();
        if st.users.owner() == Some(me.as_str()) {
            return Ok(());
        }
        if !st.user_admin(&me) {
            return self.served_by_owner(what);
        }
        match user {
            None => Ok(()),
            Some(None) => Err(not_managed(&format!(
                "RULES.md D2746: the connection {what} names is still logging in, so its user is none {me} manages"
            ))),
            Some(Some(user)) => st.may_manage(Asker::Session(&me), &user, Act::Change),
        }
    }
}
