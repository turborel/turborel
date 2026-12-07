//! \[EXTENSION\] The databases a server serves beside its default (RULES.md
//! D1551). Each is a database of its own, with its own users, settings,
//! memory budget, pools of threads, credentials, sinks of events and
//! services (`databases/served.rs`). A Hello names one (RULES.md D1550),
//! and a Hello that names none is of the default.
//!
//! The default's setting SERVER.DATABASES lists them, each by its name and
//! the directory it is kept in (`databases/listed.rs`). Before the server
//! takes connections it opens each, and as the setting changes it opens
//! those added and closes those taken out, the others served throughout.
//! What opens one by its directory and closes it is the program's
//! (`Opener`). One that fails to open is told, shown FAILED, and served by
//! none until it is opened again. The default's owner opens and closes one
//! by OPEN DATABASE and CLOSE DATABASE (RULES.md D1552), which reach them
//! through the default alone (`ServedDatabases`). A program may also serve
//! a database it opened itself (`Databases::serve`).
//!
//! A host plug-in's failure that stops one database's node fails that
//! database alone (RULES.md D229, D1551). Its connections are ended, it is
//! closed and shown FAILED, and the default's sink is told, while the
//! process and the others are served on.
//!
//! Each is opened or closed on its own, a second change of one refused
//! while the first is made. Closing one ends its connections, as END
//! CONNECTION ends one, and waits until each has ended before the program
//! closes it. INFORMATION_SCHEMA.DATABASES shows each to the default's
//! owner (`databases/table.rs`).

mod entered;
mod listed;
mod memory;
mod operated;
mod served;
mod table;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::watch;
use turborel::db::Database;
use turborel::diagnostics::{DatabaseChange, Event};
use turborel::error::{Code, Result, SqlError, SqlState};

use crate::auth::Authenticator;

pub(crate) use entered::{Entered, entered};
pub(crate) use listed::folded as folded_name;
pub use listed::{DATABASES, declare};
pub(crate) use served::{Served, serving};

/// A database a program opened, for a server to serve, and the
/// authenticators its clients prove who they are by.
pub struct Opened {
    /// The database.
    pub database: Database,
    /// Its authenticators, by mechanism, each over the database's own users.
    pub authenticators: Vec<Arc<dyn Authenticator>>,
}

/// \[EXTENSION\] What opens a database SERVER.DATABASES lists, by its name
/// and directory, and closes it, the program's (RULES.md D1551).
///
/// The contract (RULES.md R-SAFE-3) is this. `open` returns the database
/// opened, recovered from its files, with every plug-in and sink of its own
/// set, or why it could not be. It shares no state with any other database
/// the server serves, and it begins no work on the database that changes
/// its definitions, as the server changes them next (D1619). `served` is
/// called once the server serves it, and begins that work. `close` is
/// called once its connections have all ended, and closes it. Each runs on
/// a thread that may wait, and none calls back into the server.
pub trait Opener: Send + Sync {
    /// The database `name`, kept in `directory`, opened.
    ///
    /// # Errors
    ///
    /// Why it could not be opened, a failure of its recovery among them.
    fn open(&self, name: &str, directory: &str) -> Result<Opened>;
    /// \[DESIGN\] Told that the server serves `_db`, the database `_name`
    /// it opened, its own share of it made (RULES.md D1619). The work the
    /// program does on a database once it is open begins here, so it takes
    /// no turn to change the definitions before the server has made its
    /// share. A replica's such work waits for its group to commit, which
    /// may be long, and the server's share would then wait behind it, the
    /// server taking no connection meanwhile. By default it does nothing.
    fn served(&self, _name: &str, _db: &Database) {}
    /// Closes `db`, the database `name`. The server gives its directory's
    /// lock up after, whatever this did (`Database::close_without_checkpoint`,
    /// RULES.md D3826).
    ///
    /// # Errors
    ///
    /// Why it could not be closed.
    fn close(&self, name: &str, db: &Database) -> Result<()>;
}

/// The words of a database's state, as INFORMATION_SCHEMA.DATABASES shows
/// it.
const OPEN: &str = "OPEN";
const CLOSED: &str = "CLOSED";
const FAILED: &str = "FAILED";
const OPENING: &str = "OPENING";
const CLOSING: &str = "CLOSING";

/// What a database served beside the default is.
enum State {
    /// Served, with its services.
    Open(Arc<Served>),
    /// Not served.
    Closed,
    /// Not served, as it failed to open, or a failure of its own closed it.
    Failed(String),
    /// Being opened or closed, as the word says.
    Busy(&'static str),
}

/// A database's place among those served.
struct Entry {
    /// Where SERVER.DATABASES says it is kept; none for one a program gave
    /// (`Databases::serve`).
    directory: Option<String>,
    state: State,
}

/// What the handles of the databases share.
struct Registry {
    /// The server's default database, which is told what becomes of each.
    home: Database,
    entries: Mutex<BTreeMap<String, Entry>>,
    opener: Mutex<Option<Arc<dyn Opener>>>,
    /// SERVER.DATABASES as it was last told (`databases/operated.rs`).
    listed: watch::Sender<String>,
    /// The server's runtime, once it serves, on whose threads that may
    /// wait a database whose node stopped is failed.
    runtime: Mutex<Option<Handle>>,
    /// The share of the memory limit each database follows, once the
    /// server follows one (`databases/memory.rs`).
    memory: Mutex<Option<Arc<dyn turborel::memory::LimitSource>>>,
    /// What tells the database a Hello enters by the one it names, if the
    /// program set it (`Databases::set_entering`).
    entering: Mutex<Option<Entering>>,
}

/// \[EXTENSION\] What tells the database a Hello naming no range enters,
/// by the database it names, none for the default, as a compute node or
/// follower of several ranges tells it (RULES.md D4260, D4261). It gives
/// the name of a database served beside the default, or none for the
/// default.
pub type Entering = Arc<dyn Fn(Option<&str>) -> Result<Option<String>> + Send + Sync>;

/// \[EXTENSION\] The databases a server serves beside its default, a
/// handle to them shared with the server (RULES.md D1551).
#[derive(Clone)]
pub struct Databases(Arc<Registry>);

/// A refusal of a name no database served or listed has (SQLSTATE 08003).
fn not_listed(name: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] the server serves no database {name}, and SERVER.DATABASES lists none"))
        .with_state(SqlState::CONNECTION_DOES_NOT_EXIST)
}

/// A refusal of a change of a database another change of is being made
/// (SQLSTATE 08003).
fn busy(name: &str, doing: &str) -> SqlError {
    let msg = format!("[EXTENSION] the database {name} is {} already, and is changed once that is done", doing.to_lowercase());
    SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_DOES_NOT_EXIST)
}

impl Databases {
    /// Those of the server of `home`, none yet. SERVER.DATABASES is declared
    /// on `home`, and INFORMATION_SCHEMA.DATABASES and what OPEN and CLOSE
    /// DATABASE reach them by are registered with it.
    ///
    /// # Errors
    ///
    /// As declaring the setting, registering the table or setting the
    /// extension point fails.
    pub(crate) fn of(home: &Database) -> Result<Databases> {
        declare(home)?;
        let registry = Registry {
            home: home.clone(),
            entries: Mutex::default(),
            opener: Mutex::default(),
            listed: watch::Sender::new(String::new()),
            runtime: Mutex::default(),
            memory: Mutex::default(),
            entering: Mutex::default(),
        };
        let databases = Databases(Arc::new(registry));
        home.register_system_table(Box::new(table::Table(Arc::downgrade(&databases.0))))?;
        home.set_served_databases(Box::new(operated::Operated(Arc::downgrade(&databases.0))))?;
        Ok(databases)
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        // Each entry is replaced whole, so a lock a panic poisoned is whole.
        self.0.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets what opens and closes the databases SERVER.DATABASES lists.
    pub(crate) fn set_opener(&self, opener: Arc<dyn Opener>) {
        *self.0.opener.lock().unwrap_or_else(PoisonError::into_inner) = Some(opener);
    }

    fn opener(&self) -> Option<Arc<dyn Opener>> {
        self.0.opener.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] Sets what tells the database a Hello naming no range
    /// enters by the one it names (RULES.md D4260). Without it a Hello
    /// enters the database it names, or the default if it names none.
    pub fn set_entering(&self, entering: Entering) {
        *self.0.entering.lock().unwrap_or_else(PoisonError::into_inner) = Some(entering);
    }

    /// The database a Hello naming no range and naming `named` enters, as
    /// the program's `Entering` tells, or else the one it names, none for
    /// the default.
    ///
    /// # Errors
    ///
    /// As the program's `Entering` refuses the Hello.
    pub(crate) fn entering(&self, named: Option<&str>) -> Result<Option<String>> {
        let entering = self.0.entering.lock().unwrap_or_else(PoisonError::into_inner).clone();
        entering.map_or_else(|| Ok(named.map(str::to_owned)), |entering| entering(named))
    }

    /// Fails the database `name`, `db`, once a host plug-in's failure stops
    /// its node (RULES.md D229, D1551), as `fail` does, on a thread of the
    /// server's runtime that may wait. It fails the database served by the
    /// name only if its node is the one stopped, so one opened again since
    /// is served on.
    fn halting(&self, name: &str, db: &Database) {
        let (registry, name) = (Arc::downgrade(&self.0), name.to_owned());
        let told: turborel::plugin::hosted::Told = Arc::new(move |why: &str| {
            let Some(databases) = registry.upgrade().map(Databases) else { return };
            let runtime = databases.0.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let (name, why) = (name.clone(), why.to_owned());
            if let Some(runtime) = runtime {
                drop(runtime.spawn_blocking(move || databases.halted(&name, &why)));
            }
        });
        // A database closed already has no node to stop.
        drop(db.on_host_stop(told));
    }

    /// Fails the database `name` for `why` if the one served by the name is
    /// stopped.
    fn halted(&self, name: &str, why: &str) {
        if self.served(name).is_some_and(|served| served.db.host_stopped().is_ok_and(|stopped| stopped.is_some())) {
            // How its close went is told, as `closed` settles it.
            let _ = self.fail(name, why);
        }
    }

    /// Tells the default's sink what became of the database `name`.
    fn tell(&self, name: &str, change: DatabaseChange) {
        self.0.home.tell(&Event::Database { name: name.to_owned(), change });
    }

    /// \[EXTENSION\] Serves `opened` as the database `name`, an
    /// `<identifier>`, beside the default, from now until it is closed
    /// (`close`). It is the program's to close after.
    ///
    /// # Errors
    ///
    /// SQLCODE -102 if `name` is no identifier; SQLSTATE 08002 if a database
    /// of the name is served or listed; or as registering the server's
    /// tables with it fails.
    pub fn serve(&self, name: &str, opened: Opened) -> Result<()> {
        let name = listed::folded(name)?;
        if self.entries().contains_key(&name) {
            let msg = format!("[EXTENSION] a database {name} is served or listed already");
            return Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_NAME_IN_USE));
        }
        let served = Served::named(&name, opened)?;
        self.halting(&name, &served.db);
        let db = served.db.clone();
        self.entries().insert(name.clone(), Entry { directory: None, state: State::Open(served) });
        self.share_memory(&db);
        self.tell(&name, DatabaseChange::Opened);
        Ok(())
    }

    /// The services of the database `name`, if it is open and not being
    /// closed.
    pub(crate) fn served(&self, name: &str) -> Option<Arc<Served>> {
        match &self.entries().get(name)?.state {
            State::Open(served) => (!served.is_closing()).then(|| Arc::clone(served)),
            State::Closed | State::Failed(_) | State::Busy(_) => None,
        }
    }

    /// \[DESIGN\] Has the default database and each served beside it count
    /// the processors the process may run on again, so the defaults that
    /// follow them, as SERVER.WORKERS's, follow a changed allowance
    /// (RULES.md D2520). A database that cannot count, as one closing, is
    /// passed by.
    pub fn reread_processors(&self) {
        let served = self.served_beside();
        for db in std::iter::once(&self.0.home).chain(&served) {
            drop(db.reread_processors());
        }
    }

    /// The names of the databases served, in order.
    pub fn names(&self) -> Vec<String> {
        let entries = self.entries();
        entries.iter().filter(|(_, e)| matches!(e.state, State::Open(_))).map(|(name, _)| name.clone()).collect()
    }

    /// \[EXTENSION\] Opens the database `name` SERVER.DATABASES lists, by
    /// its directory, and serves it (RULES.md D1552). One open already is
    /// left so. It waits while the database recovers.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08003 if no database `name` is listed, or one is being
    /// opened or closed; or why it could not be opened, which it is told
    /// and shown by, failed.
    pub fn open(&self, name: &str) -> Result<()> {
        let directory = {
            let mut entries = self.entries();
            let entry = entries.get_mut(name).ok_or_else(|| not_listed(name))?;
            match &entry.state {
                State::Open(_) => return Ok(()),
                State::Busy(doing) => return Err(busy(name, doing)),
                State::Closed | State::Failed(_) => {}
            }
            let directory = entry.directory.clone().ok_or_else(|| not_listed(name))?;
            entry.state = State::Busy(OPENING);
            directory
        };
        let made = self.made(name, &directory);
        let (state, opened) = match made {
            Ok(served) => {
                self.halting(name, &served.db);
                let db = served.db.clone();
                (State::Open(served), Ok(db))
            }
            Err(e) => (State::Failed(e.to_string()), Err(e)),
        };
        self.settle(name, state);
        let db = opened?;
        self.share_memory(&db);
        if let Some(opener) = self.opener() {
            opener.served(name, &db);
        }
        Ok(())
    }

    /// The database `name`, kept in `directory`, opened and given its
    /// services. One whose services could not be made is closed again.
    fn made(&self, name: &str, directory: &str) -> Result<Arc<Served>> {
        let opener = self.opener().ok_or_else(|| {
            SqlError::new(Code::Connection, format!("[EXTENSION] this server opens no database by its directory, as {name} is listed"))
        })?;
        let given = opener.open(name, directory)?;
        let db = given.database.clone();
        Served::named(name, given).inspect_err(|_| {
            // Its failure to be served is what is reported, not its close,
            // and its lock is given up whatever the close did (RULES.md
            // D3826).
            let _ = opener.close(name, &db);
            let _ = db.close_without_checkpoint();
        })
    }

    /// Puts the database `name` in `state`, told as it is open, closed or
    /// failed.
    fn settle(&self, name: &str, state: State) {
        let change = match &state {
            State::Open(_) => Some(DatabaseChange::Opened),
            State::Closed => Some(DatabaseChange::Closed),
            State::Failed(why) => Some(DatabaseChange::Failed(why.clone())),
            State::Busy(_) => None,
        };
        if let Some(entry) = self.entries().get_mut(name) {
            entry.state = state;
        }
        if let Some(change) = change {
            self.tell(name, change);
        }
    }

    /// \[EXTENSION\] Closes the database `name` (RULES.md D1552). Its
    /// connections are ended, each as END CONNECTION ends one, and once
    /// every one has ended it is closed. One the server's configuration
    /// lists stays listed, closed until it is opened again; one a program
    /// gave is the program's again. One closed already is left so. The
    /// others are served throughout. \[DESIGN\] The directory's lock of one
    /// the server opened is given up whatever its opener's close did, so
    /// it is free at once, though the close failed (RULES.md D3826).
    ///
    /// # Errors
    ///
    /// SQLSTATE 08003 if no database `name` is served or listed, or one is
    /// being opened or closed; or why it could not be closed.
    pub fn close(&self, name: &str) -> Result<()> {
        self.closed(name, None)
    }

    /// \[EXTENSION\] Closes the database `name` as `close` does, for a
    /// failure of its own, `why`, which it is told and shown by.
    ///
    /// # Errors
    ///
    /// As `close`'s.
    pub fn fail(&self, name: &str, why: &str) -> Result<()> {
        self.closed(name, Some(why.to_owned()))
    }

    /// Closes the database `name`, failed for `why` if there is one.
    fn closed(&self, name: &str, why: Option<String>) -> Result<()> {
        let (served, directory) = {
            let mut entries = self.entries();
            let entry = entries.get_mut(name).ok_or_else(|| not_listed(name))?;
            let served = match &entry.state {
                State::Open(served) => Arc::clone(served),
                State::Busy(doing) => return Err(busy(name, doing)),
                State::Closed | State::Failed(_) => return Ok(()),
            };
            entry.state = State::Busy(CLOSING);
            (served, entry.directory.clone())
        };
        served.shut();
        let closed = match (&directory, self.opener()) {
            // [DESIGN] RULES.md D3826. Its directory's lock is given up
            // whatever the opener's close did, so OPEN DATABASE, or another
            // program, finds it free at once.
            (Some(_), Some(opener)) => {
                let closed = opener.close(name, &served.db);
                let given_up = served.db.close_without_checkpoint();
                closed.and(given_up)
            }
            (Some(_), None) | (None, _) => Ok(()),
        };
        if directory.is_none() {
            self.entries().remove(name);
        }
        let failed = why.or_else(|| closed.as_ref().err().map(ToString::to_string));
        self.settle(name, failed.map_or(State::Closed, State::Failed));
        closed
    }

    /// Opens what SERVER.DATABASES lists now, before the server takes
    /// connections, and from then on as it changes, on a task of the
    /// runtime's, which the server stops as it stops.
    pub(crate) async fn follow(&self) -> tokio::task::JoinHandle<()> {
        *self.0.runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(Handle::current());
        let mut changes = self.0.listed.subscribe();
        let first = changes.borrow_and_update().clone();
        self.reconciled(first).await;
        let databases = self.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let now = changes.borrow_and_update().clone();
                databases.reconciled(now).await;
            }
        })
    }

    /// Opens and closes what `text`, SERVER.DATABASES, says, on a thread
    /// that may wait.
    async fn reconciled(&self, text: String) {
        let databases = self.clone();
        // A thread that panicked has opened or closed what it could, and
        // each database it reached is told as it is.
        let _ = tokio::task::spawn_blocking(move || databases.reconcile(&text)).await;
    }

    /// Closes every database served, once the server has stopped, each as
    /// `close` does.
    pub(crate) async fn close_all(&self) {
        let databases = self.clone();
        // A thread that panicked has closed what it could.
        let _ = tokio::task::spawn_blocking(move || {
            for name in databases.names() {
                // Each failure to close is told, as `closed` settles it.
                let _ = databases.close(&name);
            }
        })
        .await;
    }
}
