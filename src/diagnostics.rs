//! \[DESIGN\] Diagnostics (RULES.md D40). They are what the database tells
//! whoever runs it, as typed events rather than printed text, to a sink
//! that is a plug-in (`Diagnostics`). By default events are dropped. A
//! server gives a sink that writes them where its operators read them, and
//! a test gives one that keeps them.
//!
//! Events are what an operator must know of the database's life and failures. They tell
//! of opening and closing, of checkpoints taken, of checkpoints overdue while the log grows
//! (RULES.md D25), and of indexes built (RULES.md D1526). They tell of changes of settings,
//! plug-ins registered, and users and the owner changed, and of the threads of background
//! work started, stopped or failing (RULES.md D55). They tell of failures beyond a
//! statement's own making, such as a damaged table, corrupt data, an I/O error, a commit
//! that failed, or memory refused, and of statements slower than DIAGNOSTICS.SLOW_STATEMENT_MS.
//!
//! A failure of a statement's own SQL, such as a syntax error, a violated
//! constraint or a conflict, is the client's. It is returned to the client
//! and is no event. Events carry no row data, but for a slow statement's
//! text. They carry no wall-clock time, since the sink stamps them as it
//! takes them. What is counted, such as I/O and pool hits, stays in
//! counters that are read when wanted.
//!
//! A server tells what it does itself through the database it serves
//! (`Database::tell`). It tells where it listens, that it stops, the
//! connections it could not take, and the TLS handshakes and logins that
//! failed. The database's DIAGNOSTICS.LEVEL is the least level told, and
//! events below it are dropped before any sink sees them.

use std::time::Duration;

mod checkpoint;
mod database;
mod replica;
mod restored;
mod storage;

pub use checkpoint::{CheckpointTook, Overdue};
pub use database::DatabaseChange;
pub use replica::ReplicaChange;
pub use restored::Restored;
pub use storage::StorageBound;

use crate::db::Opened;
use crate::error::{Code, SqlError};
use crate::threads::ThreadChange;
use crate::value::Value;

/// How much an event matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Something failed that an operator must see to.
    Error,
    /// Something went wrong, and was handled.
    Warning,
    /// The database's life, as it is opened, checkpointed and configured.
    Info,
}

impl Level {
    /// The words DIAGNOSTICS.LEVEL takes, most severe first, in the order of the levels.
    pub const WORDS: [&'static str; 3] = ["ERROR", "WARNING", "INFO"];

    /// The level `word` names, INFO for any other.
    pub fn of(word: &str) -> Level {
        if word.eq_ignore_ascii_case("ERROR") {
            Level::Error
        } else if word.eq_ignore_ascii_case("WARNING") {
            Level::Warning
        } else {
            Level::Info
        }
    }
}

/// A kind of plug-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extension {
    /// A `StorageEngine`.
    Engine,
    /// An `IndexMethod`.
    IndexMethod,
    /// A `ScalarFunction` or an `AggregateFunction`.
    Function,
    /// A `SystemTable`.
    SystemTable,
    /// A setting a plug-in declared.
    Setting,
    /// A table option a plug-in declared (RULES.md D41).
    TableOption,
    /// An index option a plug-in declared (RULES.md D41).
    IndexOption,
    /// A `CatalogStorage` (`Database::set_catalog_storage`).
    CatalogStorage,
    /// A `LogStorage` (`Database::set_log_storage`).
    LogStorage,
    /// A `HashFunction` (`Database::register_hash_function`).
    HashFunction,
    /// An `Encoding` (`Database::register_encoding`).
    Encoding,
    /// \[EXTENSION\] A `Credentials` (`Database::set_credentials`).
    Credentials,
    /// \[EXTENSION\] A data type beyond the standard (`Database::register_type`).
    DataType,
    /// \[EXTENSION\] A `ServedConnections` (`Database::set_served_connections`).
    ServedConnections,
    /// \[EXTENSION\] A `ServedDatabases` (`Database::set_served_databases`).
    ServedDatabases,
    /// \[EXTENSION\] A `Grouping` (`Database::set_grouping`, RULES.md D2930).
    Grouping,
    /// \[EXTENSION\] A ranking of full-text search (`Database::register_ranking`).
    Ranking,
    /// \[EXTENSION\] A metric of VECTOR (`Database::register_metric`).
    Metric,
    /// \[EXTENSION\] A quantizer of VECTOR (`Database::register_quantizer`).
    Quantizer,
    /// \[EXTENSION\] A model of embeddings (`Database::register_embedder`).
    Embedder,
    /// \[EXTENSION\] An `XQueryFunction` (`Database::register_xquery_function`).
    XQueryFunction,
    /// \[EXTENSION\] A `PartitionStrategy` (`Database::register_partition_strategy`).
    PartitionStrategy,
}

/// \[DESIGN\] An event of the database's.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// A database kept in a directory was opened. It was created, reopened,
    /// or recovered after a crash, with what recovery did.
    Opened(Opened),
    /// A database kept in a directory was closed cleanly.
    Closed,
    /// \[EXTENSION\] A database stopping cleanly with ARCHIVE.MODE ON
    /// archived every durable record not yet archived (RULES.md D4150). It
    /// tells the position of the last record archived, none if the log
    /// holds none yet.
    ArchivedAtStop {
        /// The last record's position archived.
        through: Option<u64>,
    },
    /// \[EXTENSION\] A database stopping cleanly with ARCHIVE.MODE ON could
    /// not archive every durable record within its bound, and stopped
    /// with the archive behind (RULES.md D4151). It tells the position of
    /// the last record archived, none if none is known, and why.
    ArchiveBehind {
        /// The last record's position archived.
        through: Option<u64>,
        /// Why the rest were not.
        error: SqlError,
    },
    /// A checkpoint was taken. It tells the number taken since the database
    /// opened, and what it took (RULES.md D810).
    CheckpointTaken {
        /// The checkpoints taken since the database opened.
        taken: u64,
        /// How long its steps took, and the pages it wrote.
        took: CheckpointTook,
    },
    /// The database's value of a setting was changed. It was set, or with
    /// no value put back to its default.
    SettingChanged {
        /// The setting.
        name: String,
        /// Its new value, if it was set.
        value: Option<Value>,
    },
    /// \[EXTENSION\] A user was created, given a new verifier, or dropped.
    /// It is for an audit of who may connect (RULES.md D43).
    UserChanged {
        /// The user's authorization identifier.
        name: String,
        /// Whether it was dropped.
        dropped: bool,
    },
    /// \[EXTENSION\] The database was given an owner.
    OwnerChanged {
        /// The owner's authorization identifier.
        name: String,
    },
    /// \[EXTENSION\] A session of `user` began with no role, as its default
    /// role `role` is no role granted to it or to PUBLIC now, revoked or
    /// dropped since it was set (RULES.md D2604).
    RolePassedOver {
        /// The user's authorization identifier.
        user: String,
        /// Its default role's name.
        role: String,
    },
    /// \[EXTENSION\] A program was asked to make a database's first user
    /// its owner as it served it, and the database had an owner already,
    /// so it kept it and nothing changed (RULES.md D1449).
    OwnerKept {
        /// The user the program was asked for, as it was given.
        name: String,
        /// The owner kept, its authorization identifier.
        owner: String,
    },
    /// \[EXTENSION\] The group of replicas keeping the database was asked
    /// to reconfigure to `members`, and committed it (RULES.md D57). It
    /// tells who asked, to audit who changes the members (RULES.md D2954).
    Reconfigured {
        /// The members, `number=host:port`, by commas.
        members: String,
        /// The session user whose statement asked it, the owner or a holder
        /// of REPLICATION_ADMIN, or none if the host program's API did.
        by: Option<String>,
    },
    /// \[EXTENSION\] The primary handed the group's primacy to `member`,
    /// and gave its view up for the member's (RULES.md D1490). It tells who
    /// asked, for an audit of who moves the primary (RULES.md D2954).
    HandedOver {
        /// The member's number.
        member: u32,
        /// The session user whose statement asked it, the owner or a holder
        /// of REPLICATION_ADMIN, or none if the host program's API did.
        by: Option<String>,
    },
    /// A plug-in was registered, under its name.
    Registered {
        /// Its kind.
        kind: Extension,
        /// Its name.
        name: String,
    },
    /// A failure an operator must know of (`Event::of`).
    Failed(SqlError),
    /// \[DESIGN\] The thread of a job of background work, labelled
    /// `label`, started, stopped, failed, or went on after a panic (RULES.md
    /// D55).
    Thread {
        /// Its label.
        label: &'static str,
        /// What happened.
        change: ThreadChange,
    },
    /// A statement whose work took DIAGNOSTICS.SLOW_STATEMENT_MS or longer.
    /// The work is a call, or a cursor's opening and fetches (`db/slow.rs`).
    /// Its text is as its session gave it, values written in it included.
    /// There is no text while anything of the database is encrypted
    /// (RULES.md D56, D1043).
    SlowStatement {
        /// Who ran it, as its session's authorization identifier.
        user: String,
        /// Its work, in milliseconds.
        millis: u64,
        /// Its text, if it may be told.
        statement: Option<String>,
        /// \[DESIGN\] The trace context of the client's request it ran for,
        /// its attribute `traceparent`, if given (RULES.md D191).
        trace: Option<String>,
    },
    /// \[DESIGN\] More of the database's files were opened again, in a
    /// minute, than FILES.MAX_OPEN lets be open. So the limit is too low for
    /// its work, and each file is closed only to be opened again (RULES.md
    /// D56). Told at most once a minute.
    FilesReopened {
        /// The files opened again in the minute.
        reopened: u64,
        /// FILES.MAX_OPEN.
        limit: u64,
    },
    /// \[DESIGN\] The log, or the tables file's side file, has grown past
    /// CHECKPOINT.OVERDUE_FACTOR times what makes a checkpoint due
    /// (CHECKPOINT.AFTER_CHANGES, CHECKPOINT.AFTER_BYTES) with no
    /// checkpoint letting it be given up (RULES.md D25). Told at most once
    /// a minute.
    CheckpointOverdue {
        /// The row changes the log keeps for want of a checkpoint.
        changes: u64,
        /// Why.
        cause: Overdue,
    },
    /// \[DESIGN\] STORAGE.MAX_BYTES bound a file the database grows on its
    /// own, as `bound` says (RULES.md D3420 to D3424).
    StorageBound {
        /// Where, and by how much.
        bound: StorageBound,
    },
    /// \[EXTENSION\] The database's claim of its store's space was found
    /// taken by another opener, so it serves nothing from now on, not even
    /// a read (RULES.md D3540, D3541). Told once.
    Fenced,
    /// \[EXTENSION\] A store journal of this id given up as it opened (RULES.md D3594).
    JournalDiscarded(String),
    /// \[EXTENSION\] A page node seeded a range from a backup (RULES.md D3609).
    Restored(Restored),
    /// \[EXTENSION\] A page node emptied its seed settings, the seed done,
    /// naming the ranges seeded under them (RULES.md D3980).
    SeedSettingsEmptied(Vec<u64>),
    /// \[EXTENSION\] A page node emptied its CLUSTER.DROP_RANGES, the drop
    /// done, naming the ranges dropped (RULES.md D3981).
    DropSettingsEmptied(Vec<u64>),
    /// \[DESIGN\] Every file of the database is in the formats
    /// STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name, the sweep
    /// `turborel-rekey` done and a checkpoint taken after it (RULES.md
    /// D48, `db/rekey.rs`). So the keys and encodings named before may be
    /// retired. Told once, until they change again.
    FormatsSettled {
        /// STORAGE.ENCODINGS.
        encodings: String,
        /// The name of the key checksums are made with. It is
        /// STORAGE.CHECKSUM_KEY, or the key the function was registered
        /// with, and empty for a function not keyed.
        checksum_key: String,
    },
    /// \[DESIGN\] An index was filled from its table's versions, as CREATE
    /// INDEX builds one, an index is built again, or recovery rebuilds one
    /// as the database is opened, its parts read on up to `workers` threads
    /// (RULES.md D1526, `db/fill.rs`).
    IndexBuilt {
        /// The index.
        index: String,
        /// The threads it took at most, its own among them.
        workers: u64,
        /// The parts its table's versions were cut into.
        parts: u64,
        /// The entries it made.
        entries: u64,
    },
    /// \[DESIGN\] An index whose structure the log holds met a change of a
    /// part it never held, as its log was replayed at position `at`, so it
    /// is built again of its rows and waits for a run of its whole
    /// structure (RULES.md D1584).
    IndexUnfollowed {
        /// The index.
        index: String,
        /// The log position of the change.
        at: u64,
    },
    /// \[EXTENSION\] The database's replica, of a group keeping its log
    /// (RULES.md D57), changed. It tells what its consensus reports, and
    /// what its transport does.
    Replica {
        /// What changed.
        change: ReplicaChange,
    },
    /// \[DESIGN\] A server began to take connections (RULES.md D42).
    Listening {
        /// Each address, Unix socket's path or named pipe's name.
        addresses: Vec<String>,
    },
    /// \[DESIGN\] A server was told to stop. It takes no connection, and
    /// lets each finish its statement until SERVER.SHUTDOWN_TIMEOUT_MS.
    Stopping {
        /// The connections it had.
        connections: u64,
    },
    /// \[DESIGN\] A server stopping went past SERVER.SHUTDOWN_TIMEOUT_MS, or
    /// was told to stop again. The statements its sessions ran were
    /// canceled, its connections closed, and their sessions rolled back.
    StopHurried {
        /// The sessions whose statements were canceled.
        sessions: u64,
    },
    /// \[DESIGN\] A server's listener failed to take a connection, as
    /// when the process has no file descriptor left. Told at most once a
    /// minute.
    AcceptFailed {
        /// The failures since the last told, this one among them.
        failures: u64,
        /// What failed.
        message: String,
    },
    /// \[DESIGN\] A client's TLS handshake failed, or did not end within
    /// SERVER.LOGIN_TIMEOUT_MS.
    TlsFailed {
        /// Who, as an address or `local`.
        peer: String,
        /// Why.
        message: String,
    },
    /// \[DESIGN\] A server took its TLS certificate chain, key and client
    /// authorities again, or a replica the chain, key and authorities of its
    /// links to the other members, on SIGHUP or a change of their settings.
    /// The connections after are secured by them.
    TlsReloaded {
        /// The certificate chain's file.
        certificate: String,
        /// \[EXTENSION\] The SHA-256 of the file of authorities it took, in
        /// lower-case hexadecimal, or empty if it took none (RULES.md
        /// D3525).
        ca_digest: String,
    },
    /// \[DESIGN\] A server, or a replica's links, could not take the TLS
    /// files again. It keeps those it had.
    TlsReloadFailed {
        /// Why.
        message: String,
    },
    /// \[EXTENSION\] A client was refused as the user it named. It is for an
    /// audit of who tried to connect (RULES.md D43), and never carries what
    /// the client proved by.
    LoginFailed {
        /// The authorization identifier it named.
        user: String,
        /// Who, as an address or `local`.
        peer: String,
        /// The mechanism of authentication it asked for.
        mechanism: String,
        /// Why, as the client was told.
        message: String,
    },
    /// \[EXTENSION\] A client logged in as `user`, told only while the node
    /// setting SERVER.LOGIN_EVENTS is ON (RULES.md D3571). It is for an
    /// audit of who connected, and never carries what the client proved by.
    Login {
        /// The authorization identifier it logged in as.
        user: String,
        /// Who, as an address or `local`.
        peer: String,
        /// The mechanism of authentication it used.
        mechanism: String,
    },
    /// \[DESIGN\] Connections refused past SERVER.MAX_CONNECTIONS. Told at
    /// most once a minute.
    ConnectionsRefused {
        /// The connections refused since the last told, this one among them.
        refused: u64,
        /// SERVER.MAX_CONNECTIONS.
        limit: u64,
    },
    /// \[DESIGN\] Logins refused as the budget of the database they log in
    /// to cannot hold their connections' floors, once the copies and the
    /// pool gave way (RULES.md D3910). Told at
    /// most once a minute.
    ConnectionsOverMemory {
        /// The logins refused since the last told, this one among them.
        refused: u64,
        /// The bytes the connections' floors and copies hold of the budget.
        charged: u64,
        /// The budget's limit.
        budget: u64,
    },
    /// \[EXTENSION\] A database a server serves beside its default was
    /// opened, closed or failed to open (RULES.md D1551), told to the
    /// default's sink. The database's own events go to its own sink alone.
    Database {
        /// The database's name.
        name: String,
        /// What became of it.
        change: DatabaseChange,
    },
    /// \[DESIGN\] The memory limit the database's budgets follow changed,
    /// or its source could not give it (RULES.md D2960, D2963). It tells the
    /// limit, where it is read from, the budget and buffer pool sized of
    /// it, and the work area and the system's cache whose defaults follow
    /// it (RULES.md D3701).
    MemoryLimit {
        /// The bytes the process may hold, or none for no limit.
        limit: Option<u64>,
        /// Where it is read from, as `Followed::source` says.
        source: String,
        /// MEMORY.BUDGET_BYTES as held to it.
        budget: u64,
        /// STORAGE.POOL_BYTES as held to it.
        pool: u64,
        /// MEMORY.WORK_BYTES, as set or by default.
        work: u64,
        /// STORAGE.SYSTEM_CACHE_BYTES, as set or by default.
        system_cache: u64,
        /// Why the source could not give it, if it could not.
        refused: Option<String>,
    },
}

impl Event {
    /// How much the event matters.
    pub fn level(&self) -> Level {
        match self {
            Event::Opened(Opened::Recovered(_))
            | Event::SlowStatement { .. }
            | Event::FilesReopened { .. }
            | Event::CheckpointOverdue { .. }
            | Event::StorageBound { .. }
            | Event::Fenced
            | Event::JournalDiscarded(_)
            | Event::StopHurried { .. }
            | Event::ArchiveBehind { .. }
            | Event::TlsFailed { .. }
            | Event::TlsReloadFailed { .. }
            | Event::LoginFailed { .. }
            | Event::IndexUnfollowed { .. }
            | Event::ConnectionsRefused { .. }
            | Event::ConnectionsOverMemory { .. }
            | Event::RolePassedOver { .. } => Level::Warning,
            Event::AcceptFailed { .. } => Level::Error,
            Event::Database { change, .. } => change.level(),
            Event::Replica { change } => change.level(),
            Event::MemoryLimit { refused, .. } => refused.as_ref().map_or(Level::Info, |_| Level::Warning),
            Event::Failed(e) => worth(e.code).unwrap_or(Level::Warning),
            Event::Thread { change, .. } => match change {
                ThreadChange::Started | ThreadChange::Stopped => Level::Info,
                ThreadChange::Failed(_) => Level::Warning,
                ThreadChange::Restarted => Level::Error,
            },
            Event::Opened(Opened::Created | Opened::Reopened)
            | Event::Closed
            | Event::ArchivedAtStop { .. }
            | Event::CheckpointTaken { .. }
            | Event::FormatsSettled { .. }
            | Event::IndexBuilt { .. }
            | Event::SettingChanged { .. }
            | Event::UserChanged { .. }
            | Event::OwnerChanged { .. }
            | Event::OwnerKept { .. }
            | Event::Reconfigured { .. }
            | Event::HandedOver { .. }
            | Event::Registered { .. }
            | Event::Restored(_)
            | Event::SeedSettingsEmptied(_)
            | Event::DropSettingsEmptied(_)
            | Event::Listening { .. }
            | Event::Stopping { .. }
            | Event::TlsReloaded { .. }
            | Event::Login { .. } => Level::Info,
        }
    }

    /// The event of failure `e`, if an operator must know of it. That is a
    /// failure of the database's making, not of the statement's.
    pub fn of(e: &SqlError) -> Option<Event> {
        worth(e.code).map(|_| Event::Failed(e.clone()))
    }
}

/// The level of a failure of `code`, if it is an event at all.
fn worth(code: Code) -> Option<Level> {
    match code {
        Code::Damaged | Code::Corrupt | Code::Io | Code::InDoubt => Some(Level::Error),
        Code::CommitFailed | Code::Resources => Some(Level::Warning),
        Code::Lexical
        | Code::Syntax
        | Code::SyntaxRule
        | Code::Privilege
        | Code::Constraint
        | Code::Data
        | Code::Cursor
        | Code::Signalled
        | Code::Cardinality
        | Code::Conflict
        | Code::Policy
        | Code::TransactionState
        | Code::Unsupported
        | Code::Connection
        | Code::Cancelled
        | Code::Dynamic
        | Code::Api => None,
    }
}

/// \[DESIGN\] The name of a sink that gives none of its own
/// (`Diagnostics::name`). No built-in setting is in this group, so what
/// the sink declares is never taken for the database's own (RULES.md D36).
pub const DIAGNOSTICS_PLUGIN: &str = "diagnostics_plugin";

/// \[DESIGN\] The least time between two tellings of one trouble that
/// goes on, a minute, for every such warning of the database's, its
/// server's and its replication's (RULES.md D36, D3928). It is how often
/// an operator hears of a trouble still there, not a pace of work, so it
/// is fixed, not a setting, and one value serves every warning, so a log
/// read at any pace shows each trouble at the same rhythm. A minute is the
/// finest step of the schedules operators' tools read logs and raise
/// alerts at, so a trouble told once a minute is seen at every look and
/// fills no more of the log than one look reads.
pub const TOLD_EVERY: Duration = Duration::from_secs(60);

/// \[DESIGN\] Where the database's events go. It is an extension point
/// (RULES.md D40).
///
/// Its contract (RULES.md R-SAFE-3) is this.
/// * `event` may be called from several threads at once, by sessions and
///   by the checkpoint thread. It returns soon, keeping or writing the
///   event elsewhere, as a statement waits for it.
/// * It never calls back into the `Database` or its sessions (RULES.md
///   R-ERR-4), and never panics.
pub trait Diagnostics: Send + Sync {
    /// Its name, which groups its settings. By default it is
    /// `DIAGNOSTICS_PLUGIN`, which no built-in setting is under (RULES.md
    /// D36).
    fn name(&self) -> &'static str {
        DIAGNOSTICS_PLUGIN
    }
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. They are declared
    /// when the database is given it (`Database::set_diagnostics`). By
    /// default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// Takes `event`.
    fn event(&self, event: &Event);
}

/// The sink of a database given none. Its events are dropped.
pub struct NoDiagnostics;

impl Diagnostics for NoDiagnostics {
    fn event(&self, _event: &Event) {}
}
