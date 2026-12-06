//! \[DESIGN\] The `Database` handle. It holds the current snapshot of the definitions and changes them (RULES.md D27), and it gives the
//! extension points and settings reached through Rust.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, Weak};
use std::thread::ThreadId;

mod admitted;
mod counts;
pub(super) mod ended;
mod events;
mod handles;
mod published;
mod seed;
mod service;
mod slots;
mod turn;

pub(super) use admitted::Admitted;
pub use counts::{Counting, DatabaseCounts, StoreState};
pub use ended::{EndedCounts, TransactionsEnded};
use handles::Program;
pub(crate) use handles::WeakDatabase;
pub(super) use published::Own;

use super::background::Background;
use super::files::DatabaseFiles;
use super::served::{ServedConnections, ServedDatabases};
use super::stores::Storages;
use super::users::Credentials;
use super::{MethodMended, Session, State, qualified_name};
use crate::catalog::{Catalog, MemoryCatalog, QualifiedName};
use crate::diagnostics::{Diagnostics, Extension, NoDiagnostics};
use crate::error::{Code, Result, SqlError, fail};
use crate::index::IndexMethod;
use crate::log::Log;
use crate::memory::Host;
use crate::optimizer::Optimizer;
use crate::physical::CostModel;
use crate::settings;
use crate::spill::Spill;
use crate::storage::StorageEngine;
use crate::sync::{Alone, lock};
use crate::txn::{Damage, LockMode, Policy, SessionEnd, Txn};
use crate::value::Value;

/// A shared handle to a database. Cloning it is cheap, and clones may be used
/// from any thread (`Send + Sync`).
///
/// A plug-in, or a closure given to `with_optimizer` or `with_cost_model`, must not call back into the database (RULES.md R-ERR-4). A call
/// back into the running session, or a change of definitions, is refused with SQLCODE -910. One into another session may conflict with its
/// locks (-911).
///
/// The program's handles, and its sessions', are counted apart from those
/// a job of its own holds while it works (`handles.rs`). As the program's
/// last is dropped, its jobs are stopped and joined. So the database goes
/// on the program's thread, and its directory's lock is given up as the
/// drop returns (RULES.md D55).
#[derive(Clone)]
pub struct Database(
    Arc<Shared>,
    // Held for its count. The program's last, dropped, joins the jobs (RULES.md D55).
    Option<Arc<Program>>,
);

/// What every handle to one database shares.
struct Shared {
    /// The current snapshot of the definitions. Held only to copy the `Arc`
    /// or to replace it, never while a statement runs. It is alone on its
    /// lines, so a copy of it, which writes its lock and its count, never
    /// takes from the sessions the line of the snapshots' count, which
    /// every statement reads (RULES.md D4000).
    current: Alone<RwLock<Arc<State>>>,
    /// The snapshots published, as sessions' own copies are checked
    /// against (`database/published.rs`).
    publications: AtomicU64,
    /// The thread changing the definitions, if one is. Changes take turns.
    changing: Mutex<Option<ThreadId>>,
    /// Signalled when a change ends, for a thread waiting its turn.
    turn_ended: Condvar,
    /// The files it was opened from, if any (`db/files.rs`).
    files: Mutex<Option<Arc<DatabaseFiles>>>,
    /// Set once it is closed, after which every call is refused.
    closed: AtomicBool,
    /// Where its events go (RULES.md D40).
    diagnostics: RwLock<Arc<dyn Diagnostics>>,
    /// Where it keeps its catalog and its log, once it is kept in a
    /// directory (`db/stores.rs`).
    storages: Storages,
    /// What makes users' verifiers, if set (`db/users.rs`).
    credentials: RwLock<Option<Arc<dyn Credentials>>>,
    /// What ends a serving server's connections, if set (`db/served.rs`).
    served: RwLock<Option<Arc<dyn ServedConnections>>>,
    /// What opens and closes the databases a server serves beside it, if
    /// set (`db/served/databases.rs`).
    served_databases: RwLock<Option<Arc<dyn ServedDatabases>>>,
    /// Its background work, checkpoints and maintenance (`db/background.rs`).
    background: Background,
    /// What the program's handles share, while one is held (`handles.rs`).
    program: Weak<Program>,
    /// The transactions in doubt, whose commit records' syncs failed. They are held, with their locks and
    /// versions, until the database is dropped, so none is rolled back or built on before recovery decides it (RULES.md D25).
    in_doubt: Mutex<Vec<Arc<Txn>>>,
    /// Its transactions committed and rolled back, as its snapshots share
    /// them (`database/ended.rs`).
    ended: Arc<ended::Ended>,
    /// What it counts of its work, as SERVER shows it (`database/counts.rs`).
    counts: counts::Counts,
    /// How it was first opened from its files, to open it again in place
    /// (`db/standby/reopen.rs`).
    opening: Mutex<Option<Arc<super::standby::Opening>>>,
    /// Its services. Opened again in place, it begins another, and the
    /// sessions of earlier ones are refused (`database/service.rs`).
    service: AtomicU64,
    /// The entries its last open's mending gave each index method.
    mended: Mutex<Vec<MethodMended>>,
    /// Whether its service is being opened again in place, when no login
    /// is taken (`database/service.rs`).
    reopening: AtomicBool,
    /// The refusal a login meets while an opening again waits for room (D3641).
    waiting_room: Mutex<Option<SqlError>>,
    /// What it keeps to be opened again once its log failed (`standby/alone.rs`, RULES.md D3820).
    alone: service::Alone,
    /// Whether its replica was removed from its group, so it stays
    /// retired however often it is opened again in place
    /// (`database/service.rs`, RULES.md D57).
    retired: AtomicBool,
    /// What its prepared statements keep, shared by its sessions
    /// (`prepared/shared.rs`, RULES.md D610).
    prepared: super::prepared::Shared,
    /// \[EXTENSION\] What each user's sessions hold now under its limits
    /// (`users/limits.rs`, RULES.md D1486).
    gauges: super::users::Gauges,
    /// \[EXTENSION\] Whether any user's log of statements is on in the
    /// snapshot published last (`database/published.rs`, RULES.md D2983).
    statement_logs: AtomicBool,
    /// \[DESIGN\] (RULES.md D1584) Where the log stood as each index's last
    /// run of its whole structure asked for was logged, so asks made
    /// before it are taken as answered (`Database::whole_wanted`).
    wholes: Mutex<std::collections::HashMap<String, crate::log::Lsn>>,
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

impl Database {
    /// An empty database with the built-in catalog, engine, index methods,
    /// set functions and rewrite rules.
    pub fn new() -> Self {
        Database::over(State::with_builtins(Box::new(MemoryCatalog::default())))
    }

    fn over(mut state: State) -> Self {
        state.keep_index_uses();
        // Its backups' views read what its background work keeps (RULES.md D166).
        let backups = Arc::default();
        crate::system::backup_tables(&mut state.system, &backups);
        let background = Background::over(Arc::clone(&state.jobs), backups);
        let db = Program::over(|program| Shared {
            current: Alone(RwLock::new(Arc::new(state))),
            publications: AtomicU64::new(0),
            changing: Mutex::new(None),
            turn_ended: Condvar::new(),
            files: Mutex::new(None),
            closed: AtomicBool::new(false),
            diagnostics: RwLock::new(Arc::new(NoDiagnostics)),
            storages: Storages::default(),
            credentials: RwLock::new(None),
            served: RwLock::new(None),
            served_databases: RwLock::new(None),
            background,
            program,
            in_doubt: Mutex::new(Vec::new()),
            opening: Mutex::new(None),
            service: AtomicU64::new(0),
            mended: Mutex::new(Vec::new()),
            reopening: AtomicBool::new(false),
            waiting_room: Mutex::new(None),
            retired: AtomicBool::new(false),
            alone: service::Alone::default(),
            ended: Arc::default(),
            counts: counts::Counts::default(),
            prepared: super::prepared::Shared::default(),
            gauges: super::users::Gauges::default(),
            statement_logs: AtomicBool::new(false),
            wholes: Mutex::default(),
        });
        db.serve_read_ahead();
        db
    }

    /// \[EXTENSION\] What each user's sessions hold now under its limits
    /// (RULES.md D1486).
    pub(super) fn gauges(&self) -> &super::users::Gauges {
        &self.0.gauges
    }

    /// \[DESIGN\] A database over a `Catalog` plug-in. Every table and index the
    /// catalog already holds gets its storage and index structure, from the
    /// built-in engines and index methods (the only ones registered yet).
    /// The built-in engines keep a database not opened from its files in
    /// memory alone, so those tables start empty.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the catalog names an engine or index method that is not built in.
    pub fn with_catalog(catalog: Box<dyn Catalog>) -> Result<Self> {
        let mut st = State::with_builtins(catalog);
        st.attach_catalog_objects()?;
        st.attach_extensions()?;
        st.published()?;
        Ok(Database::over(st))
    }

    /// The files it was opened from, if any.
    pub(super) fn files(&self) -> Result<Option<Arc<DatabaseFiles>>> {
        Ok(lock(&self.0.files)?.clone())
    }

    /// Keeps `files` as those it was opened from.
    pub(super) fn attach_files(&self, files: DatabaseFiles) -> Result<()> {
        let st = self.snapshot()?;
        st.rekey.attach(files.data.clone(), Arc::clone(&files.catalog));
        // [DESIGN] RULES.md D1482. Its free pages are taken from what it holds.
        st.files.hold_data(files.data.clone());
        drop(st);
        let files = Arc::new(files);
        self.backups().attached(&files);
        *lock(&self.0.files)? = Some(files);
        // Written in the formats its settings say, restored or given.
        self.tell_formats()
    }

    /// What its prepared statements keep (RULES.md D610).
    pub(super) fn prepared(&self) -> &super::prepared::Shared {
        &self.0.prepared
    }

    /// Its background work.
    pub(super) fn background(&self) -> &Background {
        &self.0.background
    }

    /// Where the log stood as each index's last run of its whole structure
    /// asked for was logged (`Database::whole_wanted`).
    pub(super) fn wholes(&self) -> &Mutex<std::collections::HashMap<String, crate::log::Lsn>> {
        &self.0.wholes
    }

    /// Refuses every call from now on.
    pub(super) fn mark_closed(&self) {
        self.0.closed.store(true, Ordering::Release);
    }

    /// Changes the definitions. It runs `change` on a copy of the current
    /// snapshot, and publishes the copy if `change` succeeds. A failed
    /// change leaves the definitions as they were. Changes take turns.
    /// Statements never wait for them, nor they for statements. A change of
    /// a session's call is made only in the service the call was admitted
    /// under (`refuse_unadmitted`, RULES.md D1413).
    ///
    /// # Errors
    ///
    /// The error of `change`. SQLCODE -910 if this thread is already
    /// changing the definitions (a call back from a plug-in or closure), or
    /// if a lock is poisoned. SQLCODE -919 if its call's database was or is
    /// being opened again since the call began.
    pub(super) fn change<T>(&self, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let out = self.changed(change);
        // [DESIGN] The indexes it filled are told once its turn is given
        // back, and those of a change not made never (RULES.md D1526).
        self.tell_built(out.is_ok());
        out
    }

    /// `change`'s work, with the turn taken.
    fn changed<T>(&self, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        #[cfg(feature = "test-hooks")]
        admitted::paused();
        let _turn = self.take_turn()?;
        self.refuse_unadmitted()?;
        let mut next = State::clone(&*self.snapshot()?);
        next.generation = next.generation.saturating_add(1);
        let out = change(&mut next)?;
        next.published()?;
        self.publish(next)?;
        Ok(out)
    }
}

impl Database {
    // ----- extension points -----

    /// \[DESIGN\] Sends its events to `sink` from now on (RULES.md D40). Its
    /// settings are declared and told it (`Configurable`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or a setting it declares is
    /// refused (RULES.md D36).
    pub fn set_diagnostics(&self, sink: Box<dyn Diagnostics>) -> Result<()> {
        let sink: Arc<dyn Diagnostics> = Arc::from(sink);
        self.declare_plugin(sink.name(), sink.configurable())?;
        *self.0.diagnostics.write().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&sink);
        self.tell_plugin(sink.configurable())
    }

    /// Where its events go now (`set_diagnostics`).
    pub(super) fn diagnostics(&self) -> Arc<dyn Diagnostics> {
        Arc::clone(&self.0.diagnostics.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// \[DESIGN\] Makes the spill areas of its operators, and of its
    /// plug-ins, with `spill` from now on (RULES.md D38). An area already
    /// made stays its maker's. Its settings are declared and told it
    /// (`Configurable`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or a setting it declares is
    /// refused (RULES.md D36).
    pub fn set_spill(&self, spill: Box<dyn Spill>) -> Result<()> {
        let spill: Arc<dyn Spill> = Arc::from(spill);
        self.declare_plugin(spill.name(), spill.configurable())?;
        self.snapshot()?.work.set_spill(Arc::clone(&spill));
        self.tell_plugin(spill.configurable())
    }

    /// What it provides the plug-ins registered with it.
    fn host(&self) -> Result<Host> {
        let st = self.snapshot()?;
        Ok(Host::new(Arc::clone(&st.memory), Arc::clone(&st.work), Arc::clone(&st.encodings), Arc::clone(&st.plugins)))
    }

    /// \[DESIGN\] Adds or replaces a storage engine, under its name, once it
    /// has taken what the database provides (`StorageEngine::attach`) and
    /// its kernels. Its settings are declared and their values told it.
    ///
    /// # Errors
    ///
    /// The engine's, from `attach`. SQLCODE -910 if called back from a
    /// plug-in, if a table option it declares is another plug-in's, or if a
    /// setting it declares is refused (RULES.md D36).
    pub fn register_engine(&self, engine: Box<dyn StorageEngine>) -> Result<()> {
        let (name, engine): (_, Arc<dyn StorageEngine>) = (engine.name(), Arc::from(engine));
        engine.attach(&self.host()?)?;
        engine.use_kernels(self.snapshot()?.functions.kernels_shared());
        let done = self.change(|st| {
            // [EXTENSION] RULES.md D41. A table option is one plug-in's.
            if let Some(o) = engine.table_options().iter().find(|o| st.table_options.iter().any(|(_, p)| p.name == o.name)) {
                return fail(Code::Api, format!("[DESIGN] the table option {} of engine {name} is a plug-in's", o.name));
            }
            st.declare_plugin(name, engine.configurable())?;
            st.engines.insert(name.to_owned(), Arc::clone(&engine));
            Ok(())
        });
        self.registered((Extension::Engine, name), done.and_then(|()| self.tell_plugin(engine.configurable())))
    }

    /// \[DESIGN\] Adds or replaces an index method, under its name, once it
    /// has taken what the database provides (`IndexMethod::attach`). Its
    /// settings are declared and their values told it (`Configurable`).
    ///
    /// # Errors
    ///
    /// The method's, from `attach`. SQLCODE -910 if called back from a
    /// plug-in, if an index option it declares is another plug-in's, or if
    /// a setting it declares is refused (RULES.md D36).
    pub fn register_index_method(&self, method: Box<dyn IndexMethod>) -> Result<()> {
        let (name, method): (_, Arc<dyn IndexMethod>) = (method.name(), Arc::from(method));
        method.attach(&self.host()?)?;
        let done = self.change(|st| {
            // [EXTENSION] RULES.md D41. An index option is one plug-in's.
            if let Some(o) = method.index_options().iter().find(|o| st.index_options.iter().any(|(_, p)| p.name == o.name)) {
                return fail(Code::Api, format!("[DESIGN] the index option {} of method {name} is a plug-in's", o.name));
            }
            st.declare_plugin(name, method.configurable())?;
            st.methods.insert(name.to_owned(), Arc::clone(&method));
            Ok(())
        });
        self.registered((Extension::IndexMethod, name), done.and_then(|()| self.tell_plugin(method.configurable())))
    }

    /// \[DESIGN\] Chooses the storage engine for tables in subsequent
    /// `<schema>`s, as the setting `TABLES.ENGINE` does.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no engine has that name.
    pub fn use_engine(&self, name: &str) -> Result<()> {
        self.set_builtin(settings::TABLES_ENGINE, &Value::Char(name.into()))
    }

    /// \[DESIGN\] Chooses the storage engine for one table, "AUTH.TABLE", before
    /// the `<schema>` that defines it. Overrides `use_engine` for that table, so
    /// one schema can keep tables in different engines.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no engine has that name, or `table` is not "AUTH.TABLE".
    pub fn place_table(&self, table: &str, engine: &str) -> Result<()> {
        let name = qualified_name(table)?;
        self.change(|st| {
            if !st.engines.contains_key(engine) {
                return fail(Code::Api, format!("[DESIGN] no storage engine named {engine}"));
            }
            st.placement.insert(name, engine.to_string());
            Ok(())
        })
    }

    /// \[DESIGN\] Runs `change` on the rule-based optimizer, to add rules or
    /// list them. The rules are published when `change` returns, each rule
    /// added with its setting (`optimizer::switch_name`, RULES.md D36).
    /// Statements already running keep the rules they started with.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in or from inside such a
    /// closure, or a rule's setting is refused (`State::switch_rules`).
    pub fn with_optimizer<T>(&self, change: impl FnOnce(&mut Optimizer) -> T) -> Result<T> {
        self.change(|st| {
            let out = change(&mut st.optimizer);
            st.switch_rules().map(|()| out)
        })
    }

    /// \[DESIGN\] Runs `change` on the physical planner's weights, as
    /// `with_optimizer` runs its closure, keeping them only if valid.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back as `with_optimizer` says, or if `change`
    /// leaves a weight outside its range. The weights are then unchanged.
    pub fn with_cost_model<T>(&self, change: impl FnOnce(&mut CostModel) -> T) -> Result<T> {
        self.change(|st| {
            let mut cost = st.cost();
            let out = change(&mut cost);
            cost.check()?;
            let weights = [
                ("PLANNER.INDEX_DESCENT_COST", cost.index_descent),
                ("PLANNER.SORT_COMPARE_COST", cost.sort_compare),
                ("PLANNER.EQUAL_SELECTIVITY", cost.equal_selectivity),
                ("PLANNER.RANGE_SELECTIVITY", cost.range_selectivity),
                ("PLANNER.NULL_FRACTION", cost.null_fraction),
                ("PLANNER.REORDER_GAIN", cost.reorder_gain),
                ("PLANNER.ESTIMATE_MARGIN", cost.estimate_margin),
            ];
            for (name, weight) in weights {
                st.define_setting(name, Some(&Value::Approx(weight)))?;
            }
            Ok(out)
        })
    }

    /// \[DESIGN\] What to do when an engine falls short of [X3.135-1986 §4.16].
    /// Like every setting, it is part of the definitions, so statements
    /// already running keep the one they started with.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in, or a lock is poisoned.
    pub fn set_transaction_policy(&self, policy: Policy) -> Result<()> {
        self.set_builtin(settings::TRANSACTION_STRICT, &Value::Char(settings::policy_word(policy).into()))
    }

    /// What happens to an open transaction when a session ends. The choice
    /// is implementor-defined [X3.135-1986 §7.1 GR2]. The default is Commit,
    /// so that a program that ends normally keeps its work.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in, or a lock is poisoned.
    pub fn set_session_end(&self, end: SessionEnd) -> Result<()> {
        self.set_builtin(settings::SESSION_COMMIT_AT_END, &Value::Char(settings::session_end_word(end).into()))
    }

    /// \[DESIGN\] Sets the log transactions begun from now on write to, their
    /// commit point (RULES.md D25). The log is told LOG.DURABILITY
    /// (`Log::set_durability`) now and at each change, and its settings are
    /// declared and told it (`Configurable`). By default there is no log
    /// and nothing is logged. A `MemoryLog` keeps every record until
    /// truncated. Open transactions keep their log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in, a lock is poisoned, or a
    /// setting it declares is refused (RULES.md D36).
    pub fn set_log(&self, log: Arc<dyn Log>) -> Result<()> {
        let told = Arc::clone(&log);
        // [EXTENSION] Its bytes are counted from here, the last one's first,
        // with no lock held as either is asked (RULES.md D1487, R-ERR-4).
        let before = self.snapshot().ok().and_then(|st| st.log.clone());
        self.0.counts.log_set(before.as_deref(), &*log);
        self.change(|st| {
            st.declare_plugin(log.name(), log.configurable())?;
            st.log = Some(log);
            // [DESIGN] RULES.md D1584. Its indexes' structure goes to it.
            st.link_indexes(false)
        })?;
        self.tell_plugin(told.configurable())?;
        self.tell_durability()
    }

    /// How many transactions are open, across all sessions.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn active_transactions(&self) -> Result<usize> {
        Ok(self.snapshot()?.tx.active())
    }

    /// \[DESIGN\] The tables a failed undo has damaged, sorted by name. Every
    /// statement on one is refused with SQLCODE -914 (RULES.md D19).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn damaged_tables(&self) -> Result<Vec<QualifiedName>> {
        Ok(self.snapshot()?.damaged_tables())
    }

    /// \[DESIGN\] Repairs `table`, "AUTH.TABLE", damaged by a failed undo
    /// (RULES.md D19). If only its index entries could not be put back, its
    /// rows are sound. Its indexes are built again from them under its
    /// exclusive lock, and it then takes statements again.
    ///
    /// # Errors
    ///
    /// SQLCODE -914 if its rows could not be put back. What they should be
    /// is the last checkpoint's and the log's, which opening a database
    /// kept in a directory again recovers. A database kept nowhere else has
    /// no log, and the table can only be dropped. SQLCODE -911 if a
    /// transaction holds the table (under `LockWait::NoWait`). SQLCODE -910
    /// if there is no such table. An index method's errors, building.
    pub fn repair_table(&self, table: &str) -> Result<()> {
        let name = qualified_name(table)?;
        let current = self.snapshot()?;
        let lock = Arc::clone(current.lock_of(&name)?);
        match lock.damage() {
            None => Ok(()),
            Some(Damage::Rows) => {
                let how = if self.files()?.is_some() {
                    "open the database again: it is recovered from its last checkpoint and its log"
                } else {
                    "a database kept nowhere has no log to recover them from: drop the table"
                };
                Err(SqlError::new(Code::Damaged, format!("[DESIGN] the rows of {name} could not be put back; to repair it, {how}")))
            }
            Some(Damage::Indexes) => {
                let tx = current.begin();
                current.acquire(&tx, &name, LockMode::Exclusive)?;
                let _gate = current.tx.gate.enter();
                self.change(|st| st.rebuild_indexes_where(|ix| ix.table == name))?;
                lock.repaired();
                Ok(())
            }
        }
    }

    /// \[DESIGN\] Has the engine of `table`, "AUTH.TABLE", gather its
    /// statistics anew, for the planner's estimates (`stats.rs`). An engine
    /// may also gather them by itself, as the row store does as the table
    /// changes. It is not part of any transaction, and reads the newest
    /// committed rows.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `table` is not "AUTH.TABLE" or has no storage. The
    /// engine's errors, the statistics then left as they were.
    pub fn analyze(&self, table: &str) -> Result<()> {
        let (name, state) = (qualified_name(table)?, self.snapshot()?);
        let storage = state.storage_of(&name)?;
        let passes = storage.statistics_passes();
        storage.analyze()?;
        // When they were gathered (RULES.md D991).
        state.lock_of(&name)?.gathered((storage.statistics_passes() != passes).then(|| state.clock.now()));
        Ok(())
    }

    /// Starts a session whose authorization identifier plays the role of the
    /// `<module authorization identifier>` [X3.135-1986 §5.4 SR2b, §5.6 GR4, §6.6 SR3].
    /// \[DESIGN\] For a role's name, its cell holds that role alone, and no
    /// current user identifier [ISO/IEC 9075-2:2023 §4.42.1.2]. The server
    /// signs in no role (`Database::is_role`). \[EXTENSION\] A user's
    /// session begins with the user's default role as its current role,
    /// where the role is granted to it or to PUBLIC (RULES.md D2603).
    pub fn session(&self, auth: &str) -> Session {
        let session = Session::new(self.clone(), auth);
        session.start_role();
        session
    }
}

// Unit tests of what a session does when the snapshot cannot be taken
// (RULES.md R-TEST-2 robustness).
#[cfg(test)]
mod tests;
