//! \[EXTENSION\] The databases a server serves beside this one, its
//! default, as SQL reaches them by OPEN DATABASE and CLOSE DATABASE
//! (`parser/served.rs`, RULES.md D1552), run by this database's owner. The
//! database knows nothing of a server. One that serves several registers
//! what opens and closes the others with its default alone,
//! `ServedDatabases`, an extension point. A database it serves beside has
//! none, so its owner reaches no other database (RULES.md D1551).
//!
//! It is no plug-in's kind (RULES.md D220). What it opens is a database of
//! this process, whose handle no other process could hold.

use std::sync::Arc;

use super::super::{Completion, Database, Session};
use crate::diagnostics::{Event, Extension};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::sync::{read, write};

/// \[EXTENSION\] What opens and closes the databases a server serves beside
/// its default, each by its name among those its configuration lists
/// (RULES.md D1551). It is an extension point (RULES.md D42), registered by
/// the server with its default database.
///
/// The contract (RULES.md R-SAFE-3) is this. `open` returns once the
/// database is open and its sessions are served, or with why it could not
/// be opened, a failure of its recovery among them. A database open
/// already is left as it is. `close` returns once every connection to the
/// database has ended, as END CONNECTION ends one, and the database is
/// closed. One closed already is left so. A name the configuration does not
/// list is refused with SQLSTATE 08003. Neither touches any other database,
/// nor calls back into the default (R-ERR-4).
pub trait ServedDatabases: Send + Sync {
    /// Its name, for diagnostics.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any, as the server's list of
    /// databases is told it as it changes. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// Opens the database `name` and serves it.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08003 if the configuration lists no database `name`, or
    /// why it could not be opened.
    fn open(&self, name: &str) -> Result<()>;
    /// Ends every connection to the database `name`, and closes it.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08003 if the configuration lists no database `name`, or
    /// why it could not be closed.
    fn close(&self, name: &str) -> Result<()>;
}

impl Database {
    /// \[EXTENSION\] Sets what opens and closes the databases a server
    /// serves beside this one, in place of any set before (RULES.md D1551).
    /// The server sets it on its default database alone. Its settings are
    /// declared and told it (`Configurable`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a setting it declares is refused (RULES.md D36), its
    /// lock is poisoned (RULES.md R-ERR-4), or the database is closed.
    pub fn set_served_databases(&self, served: Box<dyn ServedDatabases>) -> Result<()> {
        let served: Arc<dyn ServedDatabases> = Arc::from(served);
        self.declare_plugin(served.name(), served.configurable())?;
        *write(self.served_databases_slot())? = Some(Arc::clone(&served));
        self.emit(&Event::Registered { kind: Extension::ServedDatabases, name: served.name().to_owned() });
        self.tell_plugin(served.configurable())
    }

    /// What opens and closes the databases served beside it, if it was set.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned (RULES.md R-ERR-4).
    pub(in crate::db) fn served_databases(&self) -> Result<Option<Arc<dyn ServedDatabases>>> {
        Ok(read(self.served_databases_slot())?.clone())
    }
}

impl Session {
    /// \[EXTENSION\] Runs OPEN DATABASE, if `open`, else CLOSE DATABASE, of
    /// `name`, `at` where it begins, by the database's owner only, in a
    /// transaction or not, as it changes nothing of this database
    /// (RULES.md D1552).
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if the session's identifier is not the owner's;
    /// SQLSTATE 08003 if this database is no server's default, or its
    /// server lists no database `name`; or why it could not be opened or
    /// closed. Each is placed at the name.
    pub(in crate::db) fn served_database(&self, (name, at): (&str, usize), open: bool) -> Result<Completion> {
        let what = if open { "OPEN DATABASE" } else { "CLOSE DATABASE" };
        self.served_by_owner(what)?;
        let Some(served) = self.db.served_databases()? else {
            let msg = format!("[EXTENSION] this database is no server's default, so it opens and closes no database {name}");
            return Err(SqlError::at(Code::Connection, at, msg).with_state(SqlState::CONNECTION_DOES_NOT_EXIST));
        };
        let done = if open { served.open(name) } else { served.close(name) };
        // A failure of the database named is placed at its name.
        done.map_err(|mut e| {
            e.pos.get_or_insert(at);
            e
        })?;
        Ok(Completion::Success)
    }
}
