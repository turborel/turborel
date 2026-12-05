//! \[DESIGN\] The settings (`settings.rs`) as the database and its sessions
//! set, list and read them (RULES.md D36). A database setting is a
//! definition. It is logged, outside any transaction, and replayed with the
//! others (`db/recovery.rs`). A node's setting is never logged (D57).

use std::path::Path;
use std::sync::Arc;

use super::{Database, Session, State};

mod live;
pub(super) mod memory;
mod options;
mod own;
use crate::ast::IsolationLevel;
use crate::binder::Context;
use crate::diagnostics::{Event, Extension};
use crate::error::{Code, Result, SqlError};
use crate::log::record::Change;
use crate::params::Params;
use crate::settings::{self, Definition, Kind, LOCKS_WAIT, Listed, SESSION_COMMIT_AT_END, TRANSACTION_ISOLATION};
use crate::storage::TableOption;
use crate::system::{self, SystemTable};
use crate::txn::{LockWait, SessionEnd};
use crate::value::Value;
use crate::value::datetime::Clocked;
use options::{new_option, retaken};
pub(super) use own::OwnValues;

impl State {
    /// Refuses `value` of the setting `key` if it is STORAGE.CHECKSUM_KEY
    /// and names a key the checksum function cannot take (RULES.md D48),
    /// of a database opened from its files. Before it opens, the function
    /// is not yet the one recorded in them, and the opening refuses the key
    /// instead (`State::layout`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910, as `State::checksum_hash` says.
    fn key_taken(&self, key: settings::Key, value: &Value) -> Result<()> {
        if key != settings::CHECKSUM_KEY || self.log.is_none() {
            return Ok(());
        }
        let mut values = self.settings.clone();
        values.set_key(key, value.clone());
        self.checksum_hash(&values).map(drop)
    }

    /// Sets the database's value of the setting `name`, or its default
    /// again for none, and logs it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, it is fixed once the
    /// database is created, the value is not of its kind, or it names an
    /// engine, index method, hash function or encodings not registered;
    /// the log's errors.
    pub(super) fn define_setting(&mut self, name: &str, value: Option<&Value>) -> Result<()> {
        self.define_as(name, value, true)
    }

    /// \[DESIGN\] As `define_setting`, the value not logged. This serves a
    /// database opened to follow, for the settings given before it opened,
    /// which its replica keeps, as its log is the group's (RULES.md D57).
    pub(super) fn define_unlogged(&mut self, name: &str, value: Option<&Value>) -> Result<()> {
        self.define_as(name, value, false)
    }

    /// `define_setting`'s work, the value logged if `logged`.
    fn define_as(&mut self, name: &str, value: Option<&Value>, logged: bool) -> Result<()> {
        let key = self.settings.known(name)?;
        let definition = self.settings.definition(key).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a setting lost its definition"))?;
        let (canonical, definition_is_node) = (definition.name.clone(), definition.node);
        if let Some(refused) = (definition.effect == settings::Effect::Creation).then(|| self.creation_refused(&canonical)).flatten() {
            return Err(SqlError::new(Code::Api, refused));
        }
        let mut value = value.cloned();
        if let Some(v) = &value {
            let given = settings::accepted(&canonical, &definition.kind, v)?;
            self.key_taken(key, &given)?;
            self.value_taken(key, &given)?;
            let missing = match (&definition.kind, &given) {
                (Kind::Engine, Value::Char(engine)) => !self.engines.contains_key(engine.as_str()),
                (Kind::IndexMethod, Value::Char(method)) => !self.methods.contains_key(method.as_str()),
                (Kind::HashFunction, Value::Char(hash)) => {
                    // Kept as it is registered.
                    let found = self.hashes.iter().find(|h| h.name().eq_ignore_ascii_case(hash));
                    value = found.map(|h| Value::Char(h.name().into()));
                    found.is_none()
                }
                (Kind::Encodings, Value::Char(names)) => {
                    let found = self.encodings.canonical(names)?.ok();
                    value = found.clone().map(|s| Value::Char(s.into()));
                    found.is_none()
                }
                (
                    Kind::Engine
                    | Kind::IndexMethod
                    | Kind::HashFunction
                    | Kind::Encodings
                    | Kind::Integer { .. }
                    | Kind::Number { .. }
                    | Kind::Choice(_)
                    | Kind::Words(_)
                    | Kind::Displacement
                    | Kind::Identifier
                    | Kind::Text { .. }
                    | Kind::Columns { .. },
                    _,
                ) => false,
            };
            if missing {
                return Err(SqlError::new(Code::Api, format!("[DESIGN] {canonical}: nothing is registered under the name {given}")));
            }
        }
        let was = self.set_value_of(&canonical);
        self.settings.set(&canonical, value.as_ref())?;
        // A node's value is the node's alone, so never logged (RULES.md
        // D57). [DESIGN] Nor is a value as it was, as the settings a
        // database is started with are given again at each start (D1164).
        if definition_is_node || !logged || self.set_value_of(&canonical) == was {
            return Ok(());
        }
        self.log_definition(None, Change::Setting { name: canonical, value })
    }

    /// The value the database's setting `canonical` is set to, as a
    /// literal; none if it has its default.
    fn set_value_of(&self, canonical: &str) -> Option<String> {
        self.settings.database_values().into_iter().find(|(name, _)| name == canonical).map(|(_, value)| value.to_literal())
    }

    /// Declares the setting of each optimizer rule that has none yet,
    /// ON by default, a session's to set for itself (`optimizer::switch_name`);
    /// one declared before, as of a rule added again, is taken again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a setting of a rule's name is another kind's, or its
    /// name is too long for a setting's.
    pub(crate) fn switch_rules(&mut self) -> Result<()> {
        for rule in self.optimizer.unswitched() {
            let name = crate::optimizer::switch_name(rule);
            let key = match self.settings.key(&name) {
                Some(key) => key,
                None => self.settings.declare(Definition {
                    name: name.clone(),
                    kind: Kind::Choice(settings::SWITCHES),
                    default: Value::Char("ON".into()),
                    per_session: true,
                    node: false,
                    effect: settings::Effect::Statement,
                    doc: format!(
                        "Whether the optimizer's rule {rule} rewrites plans, ON, or not, OFF, as to compare plans made without it."
                    ),
                })?,
            };
            if self.settings.definition(key).is_none_or(|d| d.kind != Kind::Choice(settings::SWITCHES)) {
                return Err(SqlError::new(Code::Api, format!("[DESIGN] {name} is a setting of another kind than a rule's")));
            }
            self.optimizer.switched(rule, key);
        }
        Ok(())
    }
}

impl Database {
    /// \[DESIGN\] Whether a transaction that finds a table locked against it,
    /// or a row another transaction changed, waits (`LockWait::Wait`, for
    /// sessions on threads of their own) or is refused at once
    /// (`LockWait::NoWait`, the default of a database no server serves).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in, or a lock is poisoned.
    pub fn set_lock_wait(&self, wait: LockWait) -> Result<()> {
        self.set_builtin(LOCKS_WAIT, &Value::Char(settings::lock_wait_word(wait).into()))
    }

    /// Sets the database's value of the built-in setting `key`, as
    /// `set_setting` does by its name.
    ///
    /// # Errors
    ///
    /// As `set_setting`.
    pub(super) fn set_builtin(&self, key: settings::Key, value: &Value) -> Result<()> {
        let name = self.snapshot()?.settings.definition(key).map(|d| d.name.clone());
        let name = name.ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a built-in setting lost its definition"))?;
        self.set_setting(&name, value)
    }

    /// \[DESIGN\] How many statements wait now for a lock or a row another
    /// transaction holds (RULES.md D28).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in, or a lock is poisoned.
    pub fn waiting_statements(&self) -> Result<usize> {
        self.snapshot()?.tx.waiting()
    }

    /// \[DESIGN\] Sets the database's value of the setting `name`, in any
    /// case, for statements that begin from now on, or transactions, as
    /// the setting says. It is kept with the definitions, so it holds when
    /// the database is opened again. A node's setting (`Definition::node`)
    /// is kept nowhere, so its value lasts while the database runs
    /// (RULES.md D57). A value it has already is set again untold, as a
    /// replica's presented files are once it serves (D40).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, it is fixed once the
    /// database is created or is ARCHIVE.TIMELINE (RULES.md D1597), the
    /// value is not of its kind or range, or it names an engine, index
    /// method, hash function or encodings not registered.
    pub fn set_setting(&self, name: &str, value: &Value) -> Result<()> {
        self.timeline_refused(name, Code::Api)?;
        let before = self.setting(name).map(|v| v.to_literal()).ok();
        self.change(|st| st.define_setting(name, Some(value)))?;
        if self.setting(name).map(|v| v.to_literal()).ok() != before {
            self.emit(&Event::SettingChanged { name: name.to_ascii_uppercase(), value: Some(value.clone()) });
        }
        self.apply_job_policy();
        self.apply_settings()
    }

    /// Sets `name` to `value` again, as `set_setting` does, but tells no
    /// change, as the value given before the database opened was told
    /// then and is set again over its definitions' (`db/files.rs`).
    ///
    /// # Errors
    ///
    /// As `set_setting`.
    pub(super) fn set_again(&self, name: &str, value: &Value) -> Result<()> {
        self.change(|st| st.define_setting(name, Some(value)))?;
        self.apply_job_policy();
        self.apply_settings()
    }

    /// Gives the settings as they are now published to what reads them
    /// held. The memory limit is followed (`memory.rs`), and the memory
    /// budget takes MEMORY.BUDGET_BYTES held to it, the files their limits
    /// and the room's reserve's parts (RULES.md D1482), and the log
    /// LOG.DURABILITY (`Log::set_durability`). The processors are counted
    /// again, and the pools and a store's cache take their sizes
    /// (`live.rs`). Each extension and plug-in is told the database's
    /// values (`configure_plugins`).
    ///
    /// A budget that grows takes its limit before the pools grow, and one
    /// that falls takes it once they have shrunk and given back their
    /// share, so the pools' reservations never stand past a limit they are
    /// about to fit. A grace a fall of the memory limit held for the while
    /// is then kept for the transactions open. The claim to follow the
    /// limit is held until the memory is sized and a change told, and let
    /// go before the extensions and plug-ins are told (RULES.md D2962,
    /// D3324, D3480).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(super) fn apply_settings(&self) -> Result<()> {
        let (moved, claim) = self.follow_limit()?;
        let st = self.snapshot()?;
        let sizes = st.memory_sizes();
        let falls = sizes.budget < st.memory.limit();
        if !falls {
            st.memory.set_limit(sizes.budget);
        }
        st.files.set_limit(usize::try_from(st.settings.integer(settings::FILES_MAX_OPEN)).unwrap_or(usize::MAX));
        let bytes = |key| u64::try_from(st.settings.integer(key)).unwrap_or(u64::MAX);
        let pool = u64::try_from(sizes.pool).unwrap_or(u64::MAX);
        st.files.set_room(bytes(settings::STORAGE_MAX_BYTES), pool, bytes(settings::LOG_SEGMENT_BYTES));
        let applied = self.tell_durability().and_then(|()| self.tell_formats()).and_then(|()| {
            #[cfg(feature = "test-hooks")]
            memory::hook::pools();
            self.apply_live(&st)
        });
        if falls {
            st.memory.set_limit(sizes.budget);
        }
        if moved == Some(true) {
            self.settle_grace(&st);
        }
        applied?;
        self.limit_moved(moved)?;
        // The memory is sized and a change told, so the next may be followed.
        drop(claim);
        self.tell_extensions()?;
        self.archive_settings_applied()?;
        self.configure_plugins()
    }

    /// Tells its log, if it has one, LOG.DURABILITY (`Log::set_durability`).
    /// It reads a snapshot and holds no lock, as the log is a plug-in
    /// (R-ERR-4).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(super) fn tell_durability(&self) -> Result<()> {
        let st = self.snapshot()?;
        if let Some(log) = &st.log {
            log.set_durability(settings::log_durability(&st.settings));
        }
        Ok(())
    }

    /// \[DESIGN\] Tells its files, if it is kept in a directory, the formats
    /// its settings say now (RULES.md D48). These are the pipeline
    /// STORAGE.ENCODINGS names and the checksum's key STORAGE.CHECKSUM_KEY
    /// names. The data file's pages, the log's next segment, the catalog's
    /// next file and the shadows' next side files take them from then on.
    /// If the data file's other pages are behind them, it asks for the
    /// sweep that writes them again (`db/rekey.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or the settings name an
    /// encoding or a key the files cannot take.
    pub(super) fn tell_formats(&self) -> Result<()> {
        let st = self.snapshot()?;
        let Some(files) = self.files()? else { return Ok(()) };
        let formats = st.layout(&st.settings)?.formats;
        files.set_formats(&formats)?;
        if let Some(log) = &st.log {
            log.set_formats(Arc::clone(&formats.hash), formats.pipeline.clone());
        }
        self.rekey_if_behind()
    }

    /// \[DESIGN\] Records the database's values of the settings `names`,
    /// taken as what reads them starts, as those it started with. A server
    /// does so as it starts listening. INFORMATION_SCHEMA.SETTINGS shows
    /// a value set apart from the one started with as waiting for a restart
    /// (RULES.md D36). Each plug-in is then told the values, so one that
    /// keeps a setting as its reader started (`Settings::started_with`), as
    /// the server's verifiers keep SERVER.PASSWORD_ITERATIONS, takes it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, or the database is closed.
    pub fn settings_started(&self, names: &[&str]) -> Result<()> {
        let st = self.snapshot()?;
        for name in names {
            st.settings.mark_started(st.settings.known(name)?, None);
        }
        self.configure_plugins()
    }

    /// \[EXTENSION\] Notes the file at `path`, which the database does not
    /// open, but shows in INFORMATION_SCHEMA.FILES as KIND SERVER until the
    /// note is dropped. It is a server's own, as its diagnostics log
    /// (RULES.md D56). Whether it is open, and its reads and writes, are as
    /// the note is told. It is not under FILES.MAX_OPEN.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn note_file(&self, path: &Path, open: bool) -> Result<crate::files::Noted> {
        Ok(self.snapshot()?.files.note(path, open))
    }

    /// \[DESIGN\] Gives the setting `name` its default again, as
    /// `set_setting` sets it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, or it is fixed once the
    /// database is created or is ARCHIVE.TIMELINE.
    pub fn reset_setting(&self, name: &str) -> Result<()> {
        self.timeline_refused(name, Code::Api)?;
        self.change(|st| st.define_setting(name, None))?;
        self.emit(&Event::SettingChanged { name: name.to_ascii_uppercase(), value: None });
        self.apply_job_policy();
        self.apply_settings()
    }

    /// \[DESIGN\] The database's value of the setting `name`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting.
    pub fn setting(&self, name: &str) -> Result<Value> {
        let st = self.snapshot()?;
        let key = st.settings.known(name)?;
        Ok(st.settings.get(key).clone())
    }

    /// \[DESIGN\] Every setting, with the database's value of each.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn settings(&self) -> Result<Vec<Listed>> {
        Ok(self.snapshot()?.settings.list(&settings::Own::default()))
    }

    /// \[DESIGN\] Declares a setting of what serves the database, as a
    /// server's (RULES.md D42). A plug-in declares its own as it is
    /// registered (`Configurable`). A value the database was given for
    /// it before, as it was opened again, is its value.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a setting of its name is declared, its default is
    /// not of its kind, or it is a node's (`Definition::node`) and a
    /// session's or fixed at creation.
    pub fn declare_setting(&self, definition: Definition) -> Result<()> {
        let name = definition.name.clone();
        let done = self.change(|st| st.settings.declare(definition).map(|_| ()));
        self.registered((Extension::Setting, &name), done)
    }

    /// \[DESIGN\] Makes `value` the default of the setting `name` while the
    /// database runs, kept nowhere, as a server serving it gives a setting
    /// a default of its own (RULES.md D36). A value set stands, and one set
    /// to its default takes this.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, it is ARCHIVE.TIMELINE,
    /// or `value` is not of its kind.
    pub fn set_setting_default(&self, name: &str, value: &Value) -> Result<()> {
        self.timeline_refused(name, Code::Api)?;
        self.change(|st| {
            let key = st.settings.known(name)?;
            st.settings.set_default(key, value)
        })?;
        self.apply_settings()
    }

    /// \[EXTENSION\] Declares `option`, an option of every table, for the
    /// plug-in `by`, an index method or any other (RULES.md D41). Set and
    /// changed as an engine's options are, it takes effect for the
    /// statements that begin after. One that needs a rebuild makes the
    /// table and its indexes anew (`IndexMethod::create_on`), and one that
    /// does not tells them (`TableStorage::reconfigure`,
    /// `Index::reconfigure`). A table's value of it given before, as the
    /// database was opened again, is its value.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its name is not an `<identifier>`'s, or that of an
    /// option declared or of a registered engine's; if its default, or a
    /// table's value of it, is not of its kind.
    pub fn declare_table_option(&self, by: &str, option: TableOption) -> Result<()> {
        let name = option.name.clone();
        let done = self.change(|st| {
            let engines = st.engines.values().flat_map(|e| e.table_options());
            let declared = st.table_options.iter().any(|(_, o)| o.name == name) || engines.into_iter().any(|o| o.name == name);
            new_option(("a", "table"), &option, declared)?;
            let mut catalog = st.catalog.duplicate();
            for t in st.catalog.tables() {
                if let Some(options) = retaken(&option, &t.name, &t.options)? {
                    let mut desc = t.clone();
                    desc.options = options;
                    catalog.replace_table(desc);
                }
            }
            st.catalog = Arc::from(catalog);
            st.table_options.push((by.to_owned(), option));
            Ok(())
        });
        self.registered((Extension::TableOption, &name), done)
    }

    /// \[EXTENSION\] Declares `option`, an option of every index, of any
    /// method, for the plug-in `by` (RULES.md D41), as
    /// `declare_table_option` does one of every table. It is set by `CREATE
    /// INDEX ... WITH (...)` and changed by ALTER INDEX. If it changes in
    /// place, the index is told (`Index::reconfigure`). Its method reads it
    /// in the index's descriptor (`IndexMethod::create_on`). An index's
    /// value of it given before, as the database was opened again, is its
    /// value.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its name is not an `<identifier>`'s, or that of an
    /// option declared or of a registered method's; if its default, or an
    /// index's value of it, is not of its kind.
    pub fn declare_index_option(&self, by: &str, option: TableOption) -> Result<()> {
        let name = option.name.clone();
        let done = self.change(|st| {
            let methods = st.methods.values().flat_map(|m| m.index_options());
            let declared = st.index_options.iter().any(|(_, o)| o.name == name) || methods.into_iter().any(|o| o.name == name);
            new_option(("an", "index"), &option, declared)?;
            let mut catalog = st.catalog.duplicate();
            let indexes: Vec<_> = st.catalog.tables().iter().flat_map(|t| st.catalog.indexes(&t.name)).cloned().collect();
            for ix in indexes {
                if let Some(options) = retaken(&option, &ix.name, &ix.options)? {
                    let mut desc = ix;
                    desc.options = options;
                    catalog.remove_index(&desc.name);
                    catalog.add_index(desc);
                }
            }
            st.catalog = Arc::from(catalog);
            st.index_options.push((by.to_owned(), option));
            Ok(())
        });
        self.registered((Extension::IndexOption, &name), done)
    }

    /// \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] Adds or replaces a system
    /// table, under its schema and name (`system.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it would be of the Definition Schema, or named as
    /// a view of the Information Schema is; if a setting it declares is
    /// refused (`Configurable`, under its name, RULES.md D36); if called
    /// back from a plug-in, or a lock is poisoned.
    pub fn register_system_table(&self, table: Box<dyn SystemTable>) -> Result<()> {
        let table: Arc<dyn SystemTable> = Arc::from(table);
        let name = system::name_of(&*table);
        if name.auth == system::DEFINITION_SCHEMA || system::view(&name).is_some() {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] {name} is the database's own")));
        }
        let shown = name.to_string();
        let done = self.change(|st| {
            st.declare_plugin(table.name(), table.configurable())?;
            st.system.insert(name, Arc::clone(&table));
            Ok(())
        });
        self.registered((Extension::SystemTable, &shown), done.and_then(|()| self.tell_plugin(table.configurable())))
    }
}

impl Session {
    /// \[DESIGN\] Sets this session's own value of the setting `name`, one
    /// a session may set for itself, over the database's, until it ends or
    /// resets it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, it is the database's alone,
    /// or the value is not of its kind or range.
    pub fn set_setting(&self, name: &str, value: &Value) -> Result<()> {
        let st = self.db.snapshot()?;
        self.own.borrow_mut().set(&st.settings, name, Some(value))
    }

    /// \[DESIGN\] Takes the database's value of the setting `name` again.
    ///
    /// # Errors
    ///
    /// As `set_setting`.
    pub fn reset_setting(&self, name: &str) -> Result<()> {
        let st = self.db.snapshot()?;
        self.own.borrow_mut().set(&st.settings, name, None)
    }

    /// \[DESIGN\] The value of the setting `name` this session sees, its
    /// own or the database's.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting.
    pub fn setting(&self, name: &str) -> Result<Value> {
        let st = self.own_snapshot()?;
        let key = st.settings.known(name)?;
        Ok(st.settings.effective(key, &self.own.borrow()).0.clone())
    }

    /// \[DESIGN\] Every setting, with the value this session sees, and
    /// where it comes from.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn settings(&self) -> Result<Vec<Listed>> {
        Ok(self.db.snapshot()?.settings.list(&self.own.borrow()))
    }

    /// What `bind` gives, given the context of a statement of this session
    /// against `st` with `params`. The context holds the top cell of its
    /// authorization stack, whose privileges it binds with [ISO/IEC
    /// 9075-2:2023 §4.42.1.2], its SQL-session user identifier, and its own
    /// settings, which the system tables show.
    ///
    /// # Errors
    ///
    /// Those of `bind`.
    pub(super) fn bound<T>(&self, st: &State, params: &Params, bind: impl FnOnce(Context<'_>) -> Result<T>) -> Result<T> {
        crate::binder::binding_counted();
        let (own, schema) = (self.own.borrow(), self.schema.borrow());
        let now = Clocked::new(self.now.get(), params.noted());
        let collation = self.session_collation(st)?;
        let authorization = self.authorization();
        let user = authorization.of(st.catalog.roles());
        let base = Context::new(st, &authorization.auth, params);
        let compile = self.compile.borrow().clone();
        let compile = compile.as_ref();
        bind(Context { role: user.cell.role, user, own: &own, schema: &schema, now, collation: collation.as_ref(), compile, ..base })
    }

    /// What ends its open transaction when it ends (`SESSION.COMMIT_AT_END`).
    pub(super) fn session_end(&self, st: &State) -> SessionEnd {
        settings::session_end(st.settings.effective(SESSION_COMMIT_AT_END, &self.own.borrow()).0)
    }

    /// The isolation level of a transaction that names none
    /// (`TRANSACTION.ISOLATION`).
    pub(super) fn isolation(&self, st: &State) -> IsolationLevel {
        settings::isolation_level(st.settings.effective(TRANSACTION_ISOLATION, &self.own.borrow()).0)
    }

    /// Whether its transactions wait for locks (`LOCKS.WAIT`).
    pub(super) fn lock_wait(&self, st: &State) -> LockWait {
        settings::lock_wait(st.settings.effective(LOCKS_WAIT, &self.own.borrow()).0)
    }
}
