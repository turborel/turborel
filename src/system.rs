//! \[EXTENSION\] [ISO/IEC 9075:1992 §21] System tables. Their rows are made
//! from the database's definitions when a statement reads them, not read
//! from storage. The views over them are here too.
//!
//! * The Information Schema [§21.2] is the schema INFORMATION_SCHEMA
//!   (`system/information.rs`). It holds the views, each the standard's own
//!   definition over the Definition Schema, and the table
//!   INFORMATION_SCHEMA_CATALOG_NAME. SELECT on them is PUBLIC's, WITH GRANT
//!   OPTION, and no other privilege is granted, "so they cannot be
//!   updated" \[§21.1\].
//! * The Definition Schema [§21.3] is DEFINITION_SCHEMA
//!   (`system/definition.rs`). "An implementation need do no more than
//!   simulate the existence of the Definition Schema, as viewed through the
//!   Information Schema views" \[§21.1\]. So its tables are system tables
//!   that only those views read, and "the Definition Schema cannot be
//!   accessed in an SQL-statement" \[§21.1\].
//! * "An implementation may define objects that are associated with
//!   INFORMATION_SCHEMA that are not defined in this Clause" \[§21.1\].
//!   This one's own tables show what the database does. Each has its own
//!   file here and its RULES.md decision, as `SETTINGS` (D36), `USERS`
//!   (D43), `MEMORY_RESERVATIONS` (D38), `JOBS` (D55), `FILES` (D56),
//!   `FILE_FORMATS` (D48), `ASSERTION_TOTALS` (D51), `STATEMENT_STATISTICS`
//!   (D521), `STATEMENT_PLANS` (D3573), `TABLE_STATISTICS` and
//!   `INDEX_STATISTICS` (D522) and
//!   `COLUMN_STATISTICS` (D990). `builtin` lists them all.
//!
//! A system table is an extension point (`SystemTable`). A plug-in may add
//! one (`Database::register_system_table`), an engine's statistics, say.
//! Its rows are made as the statement runs. They come from the snapshot of
//! the definitions it runs against, as its user sees them and as its
//! session's own settings are. So a cursor over one keeps the rows of its
//! OPEN. Binding a view never makes them, and the Definition Schema's rows
//! of a view's columns are found by binding it.

mod activity;
mod archive;
mod backups;
mod column_stats;
mod column_storage;
mod copies;
mod definition;
mod embedding;
mod extensions;
mod files;
mod formats;
mod fulltext;
mod graph_runs;
mod host_plugins;
mod information;
mod jobs;
mod memory;
mod retained;
mod settings;
mod sizes;
mod spatial;
mod statement_log;
mod statements;
mod totals;
mod users;
mod vectors;

pub use graph_runs::{GraphRun, GraphRuns, Held, Status};

/// What a database keeps in memory of what ran since it was opened. Every
/// snapshot shares it, and it is kept as the database is opened again in
/// place. It holds the latest runs of the graph algorithms
/// (`system/graph_runs.rs`), the tallies of its statements
/// (`system/statements.rs`, RULES.md D521), the last version 7 UUID it
/// made (RULES.md D183), when its counts began (RULES.md D2550), the
/// entries of its log of statements, which an image it is opened from
/// replaces (RULES.md D2985), and its column store's conditions' cache
/// (RULES.md D3859).
#[derive(Debug, Default)]
pub struct Ran {
    /// The latest runs of the graph algorithms.
    pub graph_runs: Arc<GraphRuns>,
    /// The tallies of the statements.
    pub statements: Statements,
    /// \[EXTENSION\] The last version 7 UUID made (RULES.md D183).
    pub uuids: Arc<crate::value::types::uuid::generate::Ordered>,
    /// \[EXTENSION\] When the database's counts began, those SERVER shows
    /// of it (RULES.md D1487) and TABLE_STATISTICS's times.
    pub counts_since: Since,
    /// \[EXTENSION\] What runs at the end of each batch a node counts of its
    /// statement's progress, under the feature `test-hooks` alone (RULES.md
    /// D2642).
    pub pace: crate::exec::progress::Paced,
    /// \[EXTENSION\] The entries of the log of statements (RULES.md D2985).
    pub statement_log: crate::db::StatementLog,
    /// \[DESIGN\] (RULES.md D3859) What the column store's scans found
    /// their conditions keep of each frozen group, and the hits and misses
    /// SERVER shows of it. The column store each attaching of the
    /// database's files makes shares it (`columns/conditions.rs`).
    pub conditions: Arc<crate::engine::columns::conditions::ConditionCache>,
}

/// \[EXTENSION\] When counts began, in microseconds from 1970, by the
/// database's clock (RULES.md D2550). It is the time it is made, by the
/// system's clock, until the database is given a clock of its own.
#[derive(Debug)]
pub struct Since(std::sync::atomic::AtomicI64);

impl Default for Since {
    fn default() -> Self {
        Since(std::sync::atomic::AtomicI64::new(crate::clock::Clock::now(&crate::clock::SystemClock)))
    }
}

impl Since {
    /// When the counts began.
    pub fn get(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The counts begin, as to when, at `at`.
    pub(crate) fn set(&self, at: i64) {
        self.0.store(at, std::sync::atomic::Ordering::Relaxed);
    }
}
pub use statements::{
    DEFAULT_KEPT as STATEMENTS_KEPT_DEFAULT, GROUP as STATEMENTS_GROUP, KEPT as STATEMENTS_KEPT, ListedPlan, PLAN_LENGTH, Plans,
    Statements, Text,
};
pub use statements::{KEY_DIGITS, key_digits};

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::catalog::{ColumnDesc, QualifiedName, TableDesc, UsageDesc, owner_of};
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::lexer::MAX_IDENTIFIER_LENGTH;
use crate::settings::Own;
use crate::storage::Row;
use crate::value::Spelled;
use crate::value::{BIGINT_PRECISION, CharUnits, DataType, Decimal, INTEGER_PRECISION, Value, assign};

pub(crate) use information::views as information_views;
pub use information::{SystemView, view};
pub use settings::DESCRIPTION_LENGTH;
pub(crate) use spatial::name_of as information_view_name;
pub use spatial::{
    DEFINITION_LENGTH, DESCRIPTION_LENGTH as SRS_DESCRIPTION_LENGTH, ORGANIZATION_LENGTH, SF_INFORMTN_SCHEMA, SRS_NAME_LENGTH, SRS_SEED,
    ST_DEFINITION_SCHEMA, ST_INFORMTN_SCHEMA, SpatialRefSys, UNIT_NAME_LENGTH, UNITS, sf_public, sizing_values,
};

/// [ISO/IEC 9075:1992 §21.2.1] The schema of the Information Schema, and
/// its owner, as `CREATE SCHEMA INFORMATION_SCHEMA AUTHORIZATION
/// INFORMATION_SCHEMA` names them.
pub const INFORMATION_SCHEMA: &str = "INFORMATION_SCHEMA";

/// [ISO/IEC 9075:1992 §21.3.2] The schema of the Definition Schema.
pub const DEFINITION_SCHEMA: &str = "DEFINITION_SCHEMA";

/// [ISO/IEC 9075:1992 §4.26] "Privilege descriptors that represent
/// privileges for the owner of an object have a special grantor value,
/// "_SYSTEM"."
pub const SYSTEM_GRANTOR: &str = "_SYSTEM";

/// [ISO/IEC 9075:1992 §21.3.20 Description 2] The grantee of a privilege
/// granted to all.
pub(crate) const PUBLIC: &str = "PUBLIC";

/// \[DESIGN\] The predefined roles MONITOR and BACKUP, here where the
/// views they open read them (RULES.md D520, D2481, D3000).
pub use crate::catalog::{BACKUP, MONITOR};

/// What a system table's rows are made from. That is the snapshot of the
/// definitions the statement runs against, its user, and its session's own
/// settings.
pub struct Seen<'a> {
    /// The definitions, and what the database has registered.
    pub state: &'a State,
    /// The current authorization identifier of the statement.
    pub auth: &'a str,
    /// The session's own settings (`Session::set_setting`).
    pub own: &'a Own,
}

impl Seen<'_> {
    /// \[DESIGN\] Whether the statement's user is the database's owner
    /// (RULES.md D43). A table of what the database does, as
    /// DATABASE_COPIES, shows its rows to the owner and to no other.
    pub fn is_owner(&self) -> bool {
        self.state.users.owner() == Some(self.auth)
    }

    /// \[DESIGN\] Whether the statement's user sees what every session
    /// runs (RULES.md D520). The database's owner does. So does a user for
    /// whom the predefined role MONITOR is applicable [ISO/IEC 9075-2:2023
    /// §4.42.4], as `GRANT MONITOR TO` a user grants it (RULES.md D3000).
    pub fn may_monitor(&self) -> bool {
        may_monitor(self.state, self.auth)
    }

    /// \[DESIGN\] The memory limit the database follows and what is sized
    /// of it now, as INFORMATION_SCHEMA.SERVER shows them (RULES.md D2963).
    pub fn memory(&self) -> crate::memory::MemoryShown {
        self.state.memory_shown()
    }

    /// \[DESIGN\] Whether the statement's user takes the database's backups
    /// and sees the views of them (RULES.md D2481). The owner does, and so
    /// does a user for whom the predefined role BACKUP is applicable.
    pub fn may_back_up(&self) -> bool {
        holds_well_known(self.state, self.auth, BACKUP)
    }

    /// \[EXTENSION\] Whether the statement's user is the owner or a holder
    /// of OPERATOR, so it sees the database's copies and its group's
    /// members, which it makes and moves (RULES.md D3008).
    pub fn operates(&self) -> bool {
        self.state.users.owner() == Some(self.auth) || self.state.operator(self.auth)
    }

    /// \[EXTENSION\] Whether the statement's user is the owner, or a holder
    /// of USER_ADMIN that manages the user `name`, so it sees the user's
    /// rows of USERS and CONNECTIONS (RULES.md D2747).
    pub fn manages(&self, name: &str) -> bool {
        self.state.manages(self.auth, name)
    }

    /// \[EXTENSION\] Whether the statement's user changes the members of
    /// the group of replicas and moves its primary, as the owner or a
    /// holder of REPLICATION_ADMIN, so it sees the group in REPLICAS as the
    /// owner does (RULES.md D2952, D2955).
    pub fn administers_replication(&self) -> bool {
        self.state.administers_replication(self.auth)
    }

    /// \[EXTENSION\] The limits of the user `name`, none of each if it has
    /// none (RULES.md D1485), as a server's CONNECTIONS shows them.
    pub fn user_limits(&self, name: &str) -> crate::db::UserLimits {
        self.state.users.limits_of(name)
    }
}

/// \[DESIGN\] Whether `auth` sees what every session runs in `state`
/// (RULES.md D520), as `Seen::may_monitor` says.
pub(crate) fn may_monitor(state: &State, auth: &str) -> bool {
    holds_well_known(state, auth, MONITOR)
}

/// \[DESIGN\] Whether `auth` is the owner of the database `state` holds,
/// or one for whom `role`, MONITOR or BACKUP, is applicable [ISO/IEC
/// 9075-2:2023 §4.42.4] (RULES.md D520, D2481, D3000).
pub(crate) fn holds_well_known(state: &State, auth: &str, role: &str) -> bool {
    let Some(owner) = state.users.owner() else { return false };
    owner == auth || granted_well_known(state, auth, role)
}

/// \[DESIGN\] Whether `role`, MONITOR or BACKUP, is applicable to `auth`
/// [ISO/IEC 9075-2:2023 §4.42.4], so it was granted the role, the owner or
/// not (RULES.md D2486), as `Roles::gives_well_known` says (RULES.md D3000).
pub(crate) fn granted_well_known(state: &State, auth: &str, role: &str) -> bool {
    state.users.owner().is_some_and(|owner| state.catalog.roles().gives_well_known(owner, auth, role))
}

/// \[DESIGN\] A system table, an extension point (RULES.md D37).
///
/// Its contract (RULES.md R-SAFE-3) has three parts.
/// * `schema` and `name` are `<identifier>`s, upper case, unique together
///   among system tables, and constant. `columns` are constant, and named
///   as `<identifier>`s.
/// * Each row `rows` gives has a value for each column, of its type. A
///   character string is no longer than its column, which pads it. The
///   executor checks, and refuses a row that is not so (SQLCODE -910).
/// * `rows` only reads what `Seen` gives. It may be called from several
///   threads at once, and never calls back into the `Database` or its
///   sessions (RULES.md R-ERR-4).
pub trait SystemTable: Send + Sync {
    /// Its schema, INFORMATION_SCHEMA unless it says otherwise.
    fn schema(&self) -> &'static str {
        INFORMATION_SCHEMA
    }
    /// Its name, in its schema.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// Its columns, in order.
    fn columns(&self) -> Vec<ColumnDesc>;
    /// Its rows, as `seen` sees them.
    ///
    /// # Errors
    ///
    /// Any the table has making them.
    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>>;
}

/// The system tables, by name.
pub(crate) type SystemTables = HashMap<QualifiedName, Arc<dyn SystemTable>>;

/// The name of system table `table`.
pub(crate) fn name_of(table: &dyn SystemTable) -> QualifiedName {
    QualifiedName { auth: table.schema().to_owned(), ident: table.name().to_owned() }
}

/// The built-in system tables.
pub(crate) fn builtin() -> SystemTables {
    let mut tables: Vec<Arc<dyn SystemTable>> = vec![
        Arc::new(settings::Settings),
        Arc::new(users::Users),
        Arc::new(statement_log::StatementLog),
        Arc::new(memory::MemoryReservations),
        Arc::new(jobs::Jobs),
        Arc::new(host_plugins::HostPlugins),
        Arc::new(graph_runs::GraphAlgoRuns),
        Arc::new(files::Files),
        Arc::new(formats::FileFormats),
        Arc::new(totals::AssertionTotals),
        Arc::new(statements::StatementStatistics),
        Arc::new(statements::StatementLatency),
        Arc::new(statements::StatementPlans),
        Arc::new(information::CatalogName),
    ];
    tables.extend(definition::tables());
    tables.extend(fulltext::tables());
    tables.extend(spatial::tables());
    tables.extend(embedding::tables());
    tables.extend(extensions::tables());
    tables.extend(vectors::tables());
    tables.extend(sizes::tables());
    tables.extend(column_stats::tables());
    tables.extend(column_storage::tables());
    tables.extend(activity::tables());
    tables.into_iter().map(|t| (name_of(&*t), t)).collect()
}

/// \[EXTENSION\] Adds to `tables` the views of the backups `backups` keeps
/// (RULES.md D166). They are BACKUPS, ARCHIVED_SEGMENTS and RESTORE_POINTS,
/// ARCHIVE_STATUS (RULES.md D1615), DATABASE_COPIES (RULES.md D1543) and
/// RETAINED_HISTORY (RULES.md D2530).
pub(crate) fn backup_tables(tables: &mut SystemTables, backups: &Arc<crate::db::backup::Backups>) {
    for table in backups::tables(backups) {
        tables.insert(name_of(&*table), table);
    }
}

/// The description of system table `table`, with no constraints and no engine.
pub(crate) fn desc_of(table: &dyn SystemTable) -> TableDesc {
    TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name_of(table),
        columns: table.columns(),
        constraints: Vec::new(),
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
    }
}

/// \[DESIGN\] A read of a system table, as a plan carries it to the
/// executor. It holds the table, and the user and settings its rows are
/// made for.
#[derive(Clone)]
pub struct SystemRead {
    /// The table.
    pub(crate) table: Arc<dyn SystemTable>,
    /// The current authorization identifier of the statement.
    pub(crate) user: String,
    /// Its session's own settings.
    pub(crate) own: Own,
}

impl fmt::Debug for SystemRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SystemRead({})", name_of(&*self.table))
    }
}

impl SystemRead {
    /// The table's name.
    pub(crate) fn name(&self) -> QualifiedName {
        name_of(&*self.table)
    }

    /// Its rows, made from the definitions `state`, each checked against
    /// the table's columns.
    ///
    /// # Errors
    ///
    /// The table's, or SQLCODE -910 if a row breaks its contract.
    pub(crate) fn rows(&self, state: &State) -> Result<Vec<Row>> {
        // [ISO/IEC 9075:1992 §13.11 GR5] a declared local temporary table is
        // in no view of the Information Schema.
        let shown = state.without_declared();
        let state = shown.as_ref().unwrap_or(state);
        let rows = self.table.rows(&Seen { state, auth: &self.user, own: &self.own })?;
        checked(&desc_of(&*self.table), rows)
    }
}

/// The rows `rows` of a system table of `desc`, each of its degree, its
/// values assigned to their columns' types (a character string fitting its
/// column, padded if the column is fixed-length), none null in a NOT NULL
/// column.
///
/// # Errors
///
/// SQLCODE -910 if one is not, because the table breaks its contract.
fn checked(desc: &TableDesc, rows: Vec<Row>) -> Result<Vec<Row>> {
    let broken = |what: &str| SqlError::new(Code::Api, format!("[DESIGN] system table {} {what}", desc.name));
    rows.into_iter()
        .map(|row| {
            if row.len() != desc.columns.len() {
                return Err(broken(&format!("gave a row of {} values for {} columns", row.len(), desc.columns.len())));
            }
            row.into_iter()
                .zip(&desc.columns)
                .map(|(v, c)| {
                    if v.is_null() && c.not_null {
                        return Err(broken(&format!("gave a null for {}, which is NOT NULL", c.name)));
                    }
                    assign(v, &c.data_type, "[DESIGN] a system table's row")
                        .map_err(|e| broken(&format!("gave {}: {}", c.name, e.described())))
                })
                .collect()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Columns and values of the system tables
// ---------------------------------------------------------------------------

/// A column of CHARACTER VARYING(`length`), NOT NULL if `not_null`.
pub(crate) fn text_column((name, length): (&str, u32), not_null: bool) -> ColumnDesc {
    ColumnDesc {
        name: name.to_owned(),
        data_type: DataType::Varying { length, units: CharUnits::Characters },
        not_null,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    }
}

/// [ISO/IEC 9075:1992 §21.2.27] A column of SQL_IDENTIFIER. That is
/// CHARACTER VARYING(L), where L is the length of the longest `<identifier>`.
pub(crate) fn identifier(name: &str, not_null: bool) -> ColumnDesc {
    text_column((name, u32::try_from(MAX_IDENTIFIER_LENGTH).unwrap_or(u32::MAX)), not_null)
}

/// [ISO/IEC 9075:1992 §21.2.29] A column of CARDINAL_NUMBER, an INTEGER
/// that is not negative.
pub(crate) fn cardinal(name: &str, not_null: bool) -> ColumnDesc {
    ColumnDesc {
        name: name.to_owned(),
        data_type: DataType::Exact { precision: INTEGER_PRECISION, scale: 0, spelled: Spelled::Numeric },
        not_null,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    }
}

/// A column of counts, named `name`, NOT NULL if `not_null`. It is
/// NUMERIC of `BIGINT_PRECISION` digits, a BIGINT's. A count that may pass
/// them is shown by `sizes::maybe`.
pub(crate) fn counted(name: &str, not_null: bool) -> ColumnDesc {
    ColumnDesc {
        data_type: DataType::Exact { precision: BIGINT_PRECISION, scale: 0, spelled: Spelled::Numeric },
        ..cardinal(name, not_null)
    }
}

/// A count's value.
pub(crate) fn count(n: impl Into<i128>) -> Value {
    Value::Exact(Decimal::new(n.into(), 0))
}

/// A character string value.
pub(crate) fn text(s: &str) -> Value {
    Value::Char(s.into())
}

/// \[EXTENSION\] RULES.md D3585 The column REMARKS of a table of objects,
/// each row's remark that COMMENT ON set, null where it has none.
pub(crate) fn remarks_column() -> ColumnDesc {
    text_column(("REMARKS", crate::value::MAX_CHARACTER_LENGTH), false)
}

/// The remark kept under `key`, or the null value.
pub(crate) fn remark(seen: &Seen<'_>, key: &crate::catalog::CommentKey) -> Value {
    seen.state.catalog.comments().get(key).map_or(Value::Null, text)
}

/// The text `s`, cut at `length` characters, the length of its column.
pub(crate) fn cut_at(s: &str, length: u32) -> Value {
    text(&s.chars().take(usize::try_from(length).unwrap_or(usize::MAX)).collect::<String>())
}

/// The grantee of `u`, PUBLIC where it names none.
pub(crate) fn grantee(u: &UsageDesc) -> &str {
    u.grantee.as_deref().unwrap_or(PUBLIC)
}

/// Who holds a privilege on an object, each as its grantor, grantee and
/// whether grantably. First comes the owner's of "_SYSTEM", where there
/// is one, as `owner` gives it. Then come those of `granted`, in order.
pub(crate) fn holders<'a>(owner: Option<(&'a str, bool)>, granted: &'a [UsageDesc]) -> impl Iterator<Item = (&'a str, &'a str, bool)> {
    let first = owner.map(|(owner, grantable)| (SYSTEM_GRANTOR, owner, grantable));
    first.into_iter().chain(granted.iter().map(|u| (u.grantor.as_str(), grantee(u), u.grantable)))
}

/// Who holds a privilege on an object of schema `schema` (`holders`). The
/// schema's owner's comes first, grantable, then each of `granted`.
pub(crate) fn owned<'a>(seen: &'a Seen<'_>, schema: &'a str, granted: &'a [UsageDesc]) -> impl Iterator<Item = (&'a str, &'a str, bool)> {
    holders(Some((owner_of(&*seen.state.catalog, schema), true)), granted)
}

/// The holder of a privilege on a built-in object, PUBLIC alone, of
/// "_SYSTEM", grantably if `grantable` (`holders`).
pub(crate) fn public(grantable: bool) -> impl Iterator<Item = (&'static str, &'static str, bool)> {
    std::iter::once((SYSTEM_GRANTOR, PUBLIC, grantable))
}

/// A whole number value, of a CARDINAL_NUMBER column.
pub(crate) fn number(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX), 0))
}

/// YES or NO, as the Information Schema says whether one is.
pub(crate) fn yes(is: bool) -> Value {
    text(if is { "YES" } else { "NO" })
}

/// [ISO/IEC 9075:1992 §21.2.2] The name of the catalog, which is the value
/// of the setting CATALOG.NAME.
pub(crate) fn catalog_name(seen: &Seen<'_>) -> Value {
    seen.state.settings.get(crate::settings::CATALOG_NAME).clone()
}

/// A system table its functions define. It is of `schema` and named
/// `name`, with the columns `columns` gives and the rows `rows` makes.
pub(crate) struct Defined {
    pub(crate) schema: &'static str,
    pub(crate) name: &'static str,
    pub(crate) columns: fn() -> Vec<ColumnDesc>,
    pub(crate) rows: Rows,
}

/// How a `Defined` table makes its rows.
#[derive(Clone, Copy)]
pub(crate) enum Rows {
    /// Always.
    Infallible(fn(&Seen<'_>) -> Vec<Row>),
    /// Or fails, binding a query to find them, say.
    Fallible(fn(&Seen<'_>) -> Result<Vec<Row>>),
}

impl SystemTable for Defined {
    fn schema(&self) -> &'static str {
        self.schema
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn columns(&self) -> Vec<ColumnDesc> {
        (self.columns)()
    }
    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        match self.rows {
            Rows::Infallible(made) => Ok(made(seen)),
            Rows::Fallible(made) => made(seen),
        }
    }
}
