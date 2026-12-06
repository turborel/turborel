//! \[EXTENSION\] The databases of the ranges a compute node or a follower
//! of `turboreld` writes or serves (RULES.md D4121, D4125). Each is made
//! as a database served beside the default is (`served.rs`), sharing
//! nothing with any other: its plug-ins are registered with it, its keys
//! are a keyring of its own over `--keys`, its host plug-ins are its own,
//! and its events go to a sink of its own writing to the `--log` the
//! default's does, each line naming it, which SIGHUP opens again too. It
//! is given the node's own settings, those of the node's database, and no
//! database setting `--set` or `--config` gave, as those are the node's
//! database's (RULES.md D4125). Its users are its own, kept in its range,
//! and its clients prove who they are by the mechanisms the default's do,
//! over them. The owner `--owner` names is made once the range's node
//! writes, unless the range has one, as a compute node's start made it
//! before (RULES.md D4070).

use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel_server::auth::{Authenticator, Trust};
use turborel_server::cluster::ranged::{RangeMaker, Writing, given, range_database};
use turborel_server::log::Lines;
use turborel_server::settings::{self, TRUST_LOCAL};

use crate::served::Reopeners;
use crate::signals::Retaken;
use crate::users::{self, Owner};
use crate::{Config, Store, hosted, mechanisms, register};

/// What makes the database of each range of `turboreld`'s node.
pub(crate) struct RangeDatabases {
    /// The program's options, of which each range takes where its log
    /// goes, its keys and its checksum key.
    config: Config,
    /// The runtime the owner's making waits on.
    runtime: Handle,
    /// The ranges' sinks' reopeners, shared with SIGHUP.
    reopeners: Reopeners,
    /// The owner `--owner` names, made in each range that has none.
    owner: Option<Owner>,
    /// Whether the node trusts clients of this machine, its own
    /// SERVER.TRUST_LOCAL, as each range's clients are trusted as the
    /// node's are (RULES.md D4125).
    trusted: Mutex<bool>,
}

/// `what`, which failed, as an error of range `range`'s database.
fn refused(range: u64) -> impl Fn(String) -> SqlError {
    move |what| SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D4121: the database of range {range} cannot be made: {what}"))
}

impl RangeDatabases {
    /// What makes the ranges' databases of `config`'s node, the owner's
    /// making waiting on `runtime`, their sinks' reopeners kept in
    /// `retaken`.
    pub(crate) fn new(config: &Config, runtime: Handle, retaken: &Retaken) -> RangeDatabases {
        let owner = config.owner.clone();
        let config = Config { store: Store::Memory, settings: Vec::new(), file: None, owner: None, password_file: None, ..config.clone() };
        RangeDatabases { config, runtime, reopeners: Arc::clone(&retaken.reopeners), owner, trusted: Mutex::new(false) }
    }

    /// A sink of `db`'s events, to where the default's go, each line
    /// naming `name`.
    fn sink(&self, name: &str, db: &Database) -> std::result::Result<Lines, String> {
        let lines = match &self.config.log {
            Some(path) => Lines::appending(path)
                .map_err(|e| format!("cannot open the log {}: {e}", path.display()))?
                .noting(hosted::noted(db, path, true)?),
            None => Lines::to_stderr().map_err(|e| format!("cannot write the log: {e}"))?,
        };
        Ok(lines.naming(name))
    }

    /// `db`, range `range`'s, made ready to open as the module says.
    fn prepared(&self, range: u64, db: &Database, home: &Database) -> std::result::Result<(), String> {
        let name = range_database(range);
        let sink = self.sink(&name, db)?;
        let reopener = sink.reopener();
        db.set_diagnostics(Box::new(sink)).map_err(|e| e.to_string())?;
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).insert(name, reopener);
        let host_keys = register(db, &self.config)?;
        settings::declare(db).map_err(|e| e.to_string())?;
        given(home, db).map_err(|e| e.to_string())?;
        hosted::start(db, &self.config, &host_keys, false)
    }
}

impl RangeMaker for RangeDatabases {
    /// Its sink is let go if it cannot be made whole, so a range that
    /// failed holds nothing.
    fn made(&self, range: u64, home: &Database) -> Result<Database> {
        let trusts = settings::text(home, TRUST_LOCAL) == turborel::settings::ON;
        *self.trusted.lock().unwrap_or_else(PoisonError::into_inner) = trusts;
        let db = Database::new();
        if let Err(e) = self.prepared(range, &db, home) {
            self.closed(range, &db);
            return Err(refused(range)(e));
        }
        Ok(db)
    }

    fn authenticators(&self, range: u64, db: &Database) -> Result<Vec<Arc<dyn Authenticator>>> {
        let mut given = mechanisms(db).map_err(refused(range))?;
        let trusted = *self.trusted.lock().unwrap_or_else(PoisonError::into_inner);
        if trusted && !given.iter().any(|m| m.mechanism() == Trust.mechanism()) {
            given.push(Arc::new(Trust));
        }
        Ok(given)
    }

    /// The owner is logged, so it waits until the range's node writes, as
    /// a standby takes its range (RULES.md D4070).
    fn served(&self, _range: u64, db: &Database, (writes, tick): Writing) {
        let Some(owner) = self.owner.clone() else { return };
        let writing = users::Writing { writes, tick };
        users::once_serving(
            db,
            writing,
            &self.runtime,
            ("the owner of its range", move |primary| users::make_owner_unless_owned(primary, &owner)),
        );
    }

    fn closed(&self, range: u64, _db: &Database) {
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).remove(&range_database(range));
    }
}
