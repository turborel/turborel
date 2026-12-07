//! \[EXTENSION\] The databases of the ranges a compute node or a follower
//! of `turboreld` writes or serves (RULES.md D4121, D4125). Each is made
//! as a database served beside the default is (`served.rs`), sharing
//! nothing with any other. Its plug-ins are registered with it, its keys
//! are a keyring of its own over `--keys`, its host plug-ins are its own,
//! and its events go to a sink of its own writing to the `--log` the
//! default's does, each line naming it, which SIGHUP opens again too. It
//! is given the node's own settings, those of the node's database
//! (RULES.md D4125). The node's default range, which a client naming
//! nothing enters, takes too the database settings `--set` and `--config`
//! gave, each it declares, as the one range of a node did before it served
//! several (RULES.md D4262). Those read as a database opens are set before
//! it opens, and the others once its node writes, as they are logged. Any
//! other range takes none of them. Its users are its own, kept in its
//! range, and its clients prove who they are by the mechanisms the
//! default's do, over them. The owner `--owner` names is made once the
//! range's node writes, unless the range has one, as a compute node's
//! start made it before (RULES.md D4070).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel_server::auth::{Authenticator, Trust};
use turborel_server::cluster::ranged::{RangeMaker, Writing, default_range, given, range_database};
use turborel_server::log::Lines;
use turborel_server::settings::{self, TRUST_LOCAL};

use crate::served::Reopeners;
use crate::signals::Retaken;
use crate::users::{self, Owner};
use crate::config_file::Given;
use crate::{Config, Store, hosted, mechanisms, read_as_opened, register};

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
    /// The database settings given at start, by `--set` or `--config`,
    /// which the node's default range takes (RULES.md D4262).
    databases: Vec<Given>,
    /// The ranges made as the node's default, which take `databases`.
    defaulted: Mutex<BTreeSet<u64>>,
}

/// `what`, which failed, as an error of range `range`'s database.
fn refused(range: u64) -> impl Fn(String) -> SqlError {
    move |what| SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D4121: the database of range {range} cannot be made: {what}"))
}

impl RangeDatabases {
    /// What makes the ranges' databases of `config`'s node, the owner's
    /// making waiting on `runtime`, their sinks' reopeners kept in
    /// `retaken`, the default range given the database settings
    /// `databases`.
    pub(crate) fn new(config: &Config, runtime: Handle, retaken: &Retaken, databases: Vec<Given>) -> RangeDatabases {
        let owner = config.owner.clone();
        let config = Config { store: Store::Memory, settings: Vec::new(), file: None, owner: None, password_file: None, ..config.clone() };
        let (reopeners, trusted, defaulted) = (Arc::clone(&retaken.reopeners), Mutex::new(false), Mutex::default());
        RangeDatabases { config, runtime, reopeners, owner, trusted, databases, defaulted }
    }

    /// The database settings given at start that `db` declares, those
    /// read as it opens if `opening`, else the others.
    fn given_at_start(&self, db: &Database, opening: bool) -> Vec<Given> {
        let declared = |g: &&Given| db.setting(&g.name).is_ok() && read_as_opened(db, &g.name) == opening;
        self.databases.iter().filter(declared).cloned().collect()
    }

    /// Whether range `range` was made as the node's default.
    fn is_default(&self, range: u64) -> bool {
        self.defaulted.lock().unwrap_or_else(PoisonError::into_inner).contains(&range)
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
        // [EXTENSION] RULES.md D4262. The default range takes the database
        // settings read as it opens before it opens, as the one range did.
        if default_range(home).ok().flatten() == Some(range) {
            self.defaulted.lock().unwrap_or_else(PoisonError::into_inner).insert(range);
            self.given_at_start(db, true).iter().try_for_each(|g| g.set(db))?;
        }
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

    /// The owner and the default range's settings given at start are
    /// logged, so they wait until the range's node writes, as a standby
    /// takes its range (RULES.md D4070, D4262).
    fn served(&self, range: u64, db: &Database, (writes, tick): Writing) {
        let late = if self.is_default(range) { self.given_at_start(db, false) } else { Vec::new() };
        let owner = self.owner.clone();
        if late.is_empty() && owner.is_none() {
            return;
        }
        let writing = users::Writing { writes, tick };
        users::once_serving(
            db,
            writing,
            &self.runtime,
            ("the settings given at start and the owner of its range", move |primary| {
                late.iter().try_for_each(|g| g.set(primary))?;
                owner.as_ref().map_or(Ok(()), |owner| users::make_owner_unless_owned(primary, owner))
            }),
        );
    }

    fn closed(&self, range: u64, _db: &Database) {
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).remove(&range_database(range));
        self.defaulted.lock().unwrap_or_else(PoisonError::into_inner).remove(&range);
    }
}
