//! \[EXTENSION\] The databases `turboreld` serves beside its default, each
//! by the directory SERVER.DATABASES gives it (RULES.md D1551). Each is
//! opened as the default is, as its own database, sharing nothing with any
//! other. Its plug-ins are registered with it, its keys are a keyring of
//! its own over `--keys`, its host plug-ins and its replica's node are its
//! own, and its events go to a sink of its own. That sink writes to the
//! `--log` the default's does, each line naming the database, and SIGHUP
//! opens its file again too. Its settings are those kept with it. Its users
//! are its own, made by `turboreld --dir DIRECTORY user add` before it is
//! listed, or by its owner's SQL once it is served, and its clients prove
//! who they are by the mechanisms the default's do, over its own users.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use turborel::db::{Database, OpenOptions};
use turborel::error::{Code, Result, SqlError};
use turborel_server::databases::{Opened, Opener};
use turborel_server::log::{Lines, Reopener};
use turborel_server::replication::{self, Replication};
use turborel_server::settings;

use crate::{Config, Store, hosted, mechanisms, register};

/// The reopeners of the sinks of the databases served beside the default,
/// for SIGHUP to ask each to open its file again.
pub(crate) type Reopeners = Arc<Mutex<BTreeMap<String, Reopener>>>;

/// What opens and closes the databases `turboreld` serves beside its
/// default.
pub(crate) struct Opening {
    /// The program's options, of which each database takes where its log
    /// goes, its keys and its checksum key.
    config: Config,
    /// The runtime its replicas' nodes run on.
    runtime: Handle,
    /// The node of each database opened as a replica.
    nodes: Mutex<BTreeMap<String, Replication>>,
    /// Its sinks' reopeners, shared with SIGHUP.
    reopeners: Reopeners,
}

/// `what`, which failed, as an error of the database `name`'s opening.
fn refused(name: &str) -> impl Fn(String) -> SqlError + '_ {
    move |what| SqlError::new(Code::Api, format!("[EXTENSION] the database {name} cannot be opened: {what}"))
}

impl Opening {
    /// What opens the databases `config`'s server serves beside its
    /// default, their nodes on `runtime`, their sinks' reopeners kept in
    /// `reopeners`.
    pub(crate) fn new(config: &Config, runtime: Handle, reopeners: Reopeners) -> Opening {
        let config = Config { settings: Vec::new(), file: None, owner: None, password_file: None, ..config.clone() };
        Opening { config, runtime, nodes: Mutex::default(), reopeners }
    }

    /// A sink of the database `name`'s events, to where the default's go,
    /// each line naming it.
    fn sink(&self, name: &str, db: &Database) -> std::result::Result<Lines, String> {
        let lines = match &self.config.log {
            Some(path) => Lines::appending(path)
                .map_err(|e| format!("cannot open the log {}: {e}", path.display()))?
                .noting(hosted::noted(db, path, true)?),
            None => Lines::to_stderr().map_err(|e| format!("cannot write the log: {e}"))?,
        };
        Ok(lines.naming(name))
    }

    /// `db`, the database `name`, made ready to open from `dir`: its sink,
    /// its plug-ins, the server's settings and its host plug-ins.
    fn prepared(&self, name: &str, db: &Database, dir: &str) -> std::result::Result<(), String> {
        let sink = self.sink(name, db)?;
        let reopener = sink.reopener();
        db.set_diagnostics(Box::new(sink)).map_err(|e| e.to_string())?;
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), reopener);
        let config = Config { store: Store::Dir(PathBuf::from(dir)), ..self.config.clone() };
        let host_keys = register(db, &config)?;
        // The server's settings are declared before it opens, because a
        // replica's are read before (RULES.md D57).
        settings::declare(db).map_err(|e| e.to_string())?;
        hosted::start(db, &config, &host_keys, false)
    }

    /// Opens `db` from `dir`, as the replica its settings name if they name
    /// one (RULES.md D57), its node started on the runtime.
    fn opened(&self, db: &Database, dir: &str) -> Result<Option<Replication>> {
        let dir = PathBuf::from(dir);
        let fs = db.file_system()?;
        let Some(prepared) = replication::prepare(db, &dir, false)? else {
            db.open_files(&fs, &dir, &OpenOptions::default())?;
            return Ok(None);
        };
        let holds = db.open_following(&fs, &dir, &OpenOptions::default())?;
        prepared.start(db, &self.runtime, holds).map(Some)
    }
}

impl Opener for Opening {
    /// Its sink, plug-ins, host plug-ins and node are let go if it cannot
    /// be opened whole, so a database that failed holds nothing.
    fn open(&self, name: &str, directory: &str) -> Result<Opened> {
        let db = Database::new();
        let opened = self.prepared(name, &db, directory).map_err(refused(name)).and_then(|()| {
            if let Some(node) = self.opened(&db, directory)? {
                self.nodes.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), node);
            }
            mechanisms(&db).map_err(refused(name))
        });
        match opened {
            Ok(authenticators) => Ok(Opened { database: db, authenticators }),
            Err(e) => {
                // Why it could not be opened is what is reported; a close
                // of one never opened fails too, and says nothing more.
                let _ = self.close(name, &db);
                Err(e)
            }
        }
    }

    fn close(&self, name: &str, db: &Database) -> Result<()> {
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        let node = self.nodes.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        let stopped = node.map_or(Ok(()), |node| node.stop(db));
        stopped.and(db.close())
    }
}
