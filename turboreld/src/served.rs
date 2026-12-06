//! \[EXTENSION\] The databases `turboreld` serves beside its default, each
//! by the directory SERVER.DATABASES gives it (RULES.md D1551). Each is
//! opened as the default is, as its own database, sharing nothing with any
//! other. Its plug-ins are registered with it, its keys are a keyring of
//! its own over `--keys`, its host plug-ins and its replica's node are its
//! own, and its events go to a sink of its own. That sink writes to the
//! `--log` the default's does, each line naming the database, and SIGHUP
//! opens its file again too. Its settings are those kept with it, and
//! those of the configuration file `turboreld.toml` in its directory if
//! there is one, set as `--config` sets the default's, so its node's are
//! given there (RULES.md D57). Its users are its own, made by `turboreld --dir DIRECTORY user add` before it is
//! listed, or by its owner's SQL once it is served, and its clients prove
//! who they are by the mechanisms the default's do, over its own users.
//! A replica's database in a directory of none yet is of a new group if
//! the program was given `--owner`, which makes that owner once it serves,
//! as it does for the default. That and the settings of its file it logs
//! wait until the server serves it (`Opener::served`, RULES.md D1619), as
//! the default's wait until the server is made. One opened as itself is
//! opened again in place once its log fails, as the default is (RULES.md
//! D3820), and one that cannot be closed cleanly is closed as a crash
//! leaves it, so its directory's lock is always given up (RULES.md D3823).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use turborel::db::{Database, OpenOptions};
use turborel::error::{Code, Result, SqlError};
use turborel_server::databases::{Opened, Opener};
use turborel_server::log::{Lines, Reopener};
use turborel_server::replication::{self, Replication};
use turborel_server::settings;

use crate::config_file::{self, Given};
use crate::signals::{Members, Retaken};
use crate::users::{self, Owner};
use crate::{Config, Store, hosted, mechanisms, read_as_opened, register};

/// \[EXTENSION\] The configuration file a database served beside the
/// default may hold in its directory, of settings of its own as `--config`
/// gives the default's (RULES.md D1551). It is the node's own, so an
/// export leaves it behind (RULES.md D3510).
pub(crate) use turborel::db::export::OWN_CONFIG;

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
    /// The node of each database opened as a replica, or made a group of
    /// one in place since (RULES.md D2930).
    nodes: Arc<Mutex<BTreeMap<String, Replication>>>,
    /// The settings of its file each replica opened sets once it serves,
    /// kept until the server serves it (RULES.md D1619).
    settling: Mutex<BTreeMap<String, Vec<Given>>>,
    /// Its sinks' reopeners, shared with SIGHUP.
    reopeners: Reopeners,
    /// Its replicas' transports, shared with SIGHUP, which takes their TLS
    /// again (RULES.md D1627).
    members: Members,
    /// The databases whose hold SIGHUP takes again (RULES.md D2488).
    #[cfg(unix)]
    retaken: Retaken,
    /// The owner `--owner` names, which tells that a replica's group is
    /// new where its directory holds no database yet.
    owner: Option<Owner>,
}

/// `what`, which failed, as an error of the database `name`'s opening.
fn refused(name: &str) -> impl Fn(String) -> SqlError + '_ {
    move |what| SqlError::new(Code::Api, format!("[EXTENSION] the database {name} cannot be opened: {what}"))
}

impl Opening {
    /// What opens the databases `config`'s server serves beside its
    /// default, their nodes on `runtime`, their sinks' reopeners and their
    /// replicas' transports kept in `retaken`.
    pub(crate) fn new(config: &Config, runtime: Handle, retaken: &Retaken) -> Opening {
        let owner = config.owner.clone();
        let config = Config { settings: Vec::new(), file: None, owner: None, password_file: None, ..config.clone() };
        let (reopeners, members) = (Arc::clone(&retaken.reopeners), Arc::clone(&retaken.members));
        Opening {
            config,
            runtime,
            nodes: Arc::default(),
            settling: Mutex::default(),
            reopeners,
            members,
            #[cfg(unix)]
            retaken: retaken.clone(),
            owner,
        }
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
    /// its plug-ins, the server's settings, those of its own configuration
    /// file read as it opens, and its host plug-ins. It gives the file's
    /// others, to set once it is open.
    fn prepared(&self, name: &str, db: &Database, dir: &str) -> std::result::Result<Vec<Given>, String> {
        let file = Some(Path::new(dir).join(OWN_CONFIG)).filter(|f| f.is_file());
        let config = Config { store: Store::Dir(PathBuf::from(dir)), file, ..self.config.clone() };
        // Read first, so a file that is wrong touches nothing.
        let entries = config_file::entries(&config)?;
        // Its hold is taken again from its own file on SIGHUP (RULES.md D2488).
        #[cfg(unix)]
        self.retaken.hold(name.to_owned(), crate::held::Held::new(db.clone(), config.file.clone(), &[]));
        let sink = self.sink(name, db)?;
        let reopener = sink.reopener();
        db.set_diagnostics(Box::new(sink)).map_err(|e| e.to_string())?;
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), reopener);
        let host_keys = register(db, &config)?;
        // The server's settings are declared before it opens, because a
        // replica's are read before (RULES.md D57).
        settings::declare(db).map_err(|e| e.to_string())?;
        let given = config_file::given(db, &config, entries)?;
        let (early, late): (Vec<_>, Vec<_>) = given.into_iter().partition(|g| read_as_opened(db, &g.name));
        early.iter().try_for_each(|g| g.set(db))?;
        hosted::start(db, &config, &host_keys, false)?;
        // The files a replica presents are read before it opens, and set
        // again after with the others. A directory made a group in place
        // names its member (RULES.md D2932).
        replication::adopt(db, Path::new(dir)).map_err(|e| e.to_string())?;
        if replication::replicated(db) {
            late.iter().filter(|g| crate::before_open(&g.name)).try_for_each(|g| g.set(db))?;
        }
        Ok(late)
    }

    /// Opens `db`, the database `name`, from `dir`, as the replica its
    /// settings name if they name one (RULES.md D57), its node started on
    /// the runtime, then sets `late`. A replica sets the node's own of
    /// `late` at once, whatever its role (D3320), and gives its node and
    /// the others instead, set once the server serves it (`served`).
    fn opened(&self, name: &str, db: &Database, dir: &str, late: Vec<Given>) -> Result<Option<(Replication, Vec<Given>)>> {
        let dir = PathBuf::from(dir);
        let fs = db.file_system()?;
        let Some(prepared) = replication::prepare(db, &dir, self.owner.is_some())? else {
            db.open_files(&fs, &dir, &OpenOptions::default())?;
            // [DESIGN] RULES.md D3820. Opened again in place once its log failed.
            db.reopen_when_stopped()?;
            late.iter().try_for_each(|g| g.set(db)).map_err(refused(name))?;
            self.offer_grouping(name, db, &dir)?;
            return Ok(None);
        };
        let holds = db.open_following(&fs, &dir, &OpenOptions::default())?;
        let (own, late): (Vec<_>, Vec<_>) = late.into_iter().partition(|g| crate::of_the_node(db, &g.name));
        own.iter().try_for_each(|g| g.set(db)).map_err(refused(name))?;
        let node = prepared.start(db, &self.runtime, holds)?;
        Ok(Some((node, late)))
    }
}

impl Opening {
    /// Has ALTER DATABASE REPLICATION MEMBERS make `db`, the database
    /// `name` opened from `dir` as itself, a group of one in place, its
    /// node then kept as a replica's opened is (RULES.md D2930).
    fn offer_grouping(&self, name: &str, db: &Database, dir: &Path) -> Result<()> {
        let (nodes, members, named) = (Arc::clone(&self.nodes), Arc::clone(&self.members), name.to_owned());
        let keep: replication::Keep = Arc::new(move |node: Replication| {
            members.lock().unwrap_or_else(PoisonError::into_inner).insert(named.clone(), Arc::clone(node.transport()));
            nodes.lock().unwrap_or_else(PoisonError::into_inner).insert(named.clone(), node);
        });
        replication::offer_grouping(db, dir, &self.runtime, keep)
    }
}

impl Opener for Opening {
    /// Its sink, plug-ins, host plug-ins and node are let go if it cannot
    /// be opened whole, so a database that failed holds nothing.
    fn open(&self, name: &str, directory: &str) -> Result<Opened> {
        let db = Database::new();
        let opened = self.prepared(name, &db, directory).map_err(refused(name)).and_then(|late| {
            if let Some((node, late)) = self.opened(name, &db, directory, late)? {
                self.members.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), Arc::clone(node.transport()));
                self.nodes.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), node);
                self.settling.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned(), late);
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

    /// A replica's settings of its file are set, and the owner `--owner`
    /// names is made unless it has one, once it serves as primary. Both
    /// are logged, and wait for the group to commit them, so they begin
    /// only now that the server has made its share of the database
    /// (RULES.md D1619). One closed meanwhile has nothing to begin.
    fn served(&self, name: &str, db: &Database) {
        let Some(late) = self.settling.lock().unwrap_or_else(PoisonError::into_inner).remove(name) else { return };
        let nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(node) = nodes.get(name) else { return };
        let owner = self.owner.clone();
        users::once_serving(
            db,
            users::Writing::of_replica(node),
            &self.runtime,
            ("the settings of its configuration file", move |primary| {
                late.iter().try_for_each(|g| g.set(primary))?;
                owner.as_ref().map_or(Ok(()), |owner| users::make_owner_unless_owned(primary, owner))
            }),
        );
    }

    fn close(&self, name: &str, db: &Database) -> Result<()> {
        self.reopeners.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        self.members.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        #[cfg(unix)]
        self.retaken.holds.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        self.settling.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        let node = self.nodes.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        let stopped = node.map_or(Ok(()), |node| node.stop(db));
        // [DESIGN] RULES.md D3823. One that cannot be closed cleanly is
        // closed as a crash leaves it, so its directory's lock is given up
        // and opening it again recovers it. Why it was not clean is told.
        stopped.and(db.close().or_else(|refused| db.close_without_checkpoint().and(Err(refused))))
    }
}

#[cfg(test)]
mod tests;
