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
    /// \[EXTENSION\] Whose the connection `id` is, so a holder of
    /// USER_ADMIN ends the connections of the users it manages alone
    /// (RULES.md D2746). By default it tells none, and a holder then asks
    /// no connection.
    fn user_of(&self, id: u64) -> ConnectionUser {
        let _ = id;
        ConnectionUser::Untold
    }
}

/// \[EXTENSION\] Whose a served connection is, as `ServedConnections`
/// tells it (RULES.md D2746).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionUser {
    /// No connection of the ID is served, or the server tells no user.
    Untold,
    /// The connection is still logging in, and has no user yet.
    LoggingIn,
    /// The connection's user, once it has signed in.
    User(String),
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
        let asked = self.served_by_manager(what, served.as_deref().map_or(ConnectionUser::Untold, |s| s.user_of(id)))?;
        let end = matches!(stmt, ServedStatement::End { .. });
        let done = asked && served.is_some_and(|s| if end { s.end(id) } else { s.cancel(id) });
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
    /// database has none, with SQLSTATE 42T01 if it holds OPERATOR
    /// (RULES.md D3004).
    fn served_by_owner(&self, what: &str) -> Result<()> {
        let (st, me) = (self.db.snapshot()?, self.auth());
        if st.users.owner() == Some(me.as_str()) {
            return Ok(());
        }
        if let Some(refused) = st.operator_refused(&me, what) {
            return Err(refused);
        }
        fail(Code::Privilege, format!("[EXTENSION] only the database's owner runs {what}, and {me} is not it"))
    }

    /// \[EXTENSION\] Checks that `what`, END or CANCEL CONNECTION of a
    /// connection of the user `user`, is run by the owner, or by a holder
    /// of USER_ADMIN that manages the user (RULES.md D2746). It is whether
    /// the connection is asked. A holder asks no connection whose user is
    /// not told, so it is told none is served, and one still logging in
    /// has no user a holder manages.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if the session's identifier is neither the owner's nor
    /// a holder's; -104, SQLSTATE 42T01, if it is a holder's and the user
    /// is not one it manages.
    fn served_by_manager(&self, what: &str, user: ConnectionUser) -> Result<bool> {
        let st = self.db.snapshot()?;
        let me = self.auth();
        if st.users.owner() == Some(me.as_str()) {
            return Ok(true);
        }
        if !st.user_admin(&me) {
            return self.served_by_owner(what).map(|()| true);
        }
        match user {
            ConnectionUser::Untold => Ok(false),
            ConnectionUser::LoggingIn => Err(not_managed(&format!(
                "RULES.md D2746: the connection {what} names is still logging in, so its user is none {me} manages"
            ))),
            ConnectionUser::User(user) => st.may_manage(Asker::Session(&me), &user, Act::Change).map(|()| true),
        }
    }
}
