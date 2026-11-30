//! \[DESIGN\] Diagnostics (RULES.md D40): what the database tells whoever runs
//! it, as typed events rather than printed text, to a sink that is a
//! plug-in (`Diagnostics`). By default events are dropped; a server gives
//! a sink that writes them where its operators read them, and a test one
//! that keeps them.
//!
//! Events are what an operator must know of the database's life and
//! failures: opening and closing, checkpoints taken, and overdue while the
//! log grows (RULES.md D25), changes of settings,
//! plug-ins registered, users and the owner changed, the threads of
//! background work started, stopped or failing (RULES.md D55), failures
//! beyond a statement's own
//! making (a damaged table, corrupt data, an I/O error, a commit that
//! failed, memory refused), and statements slower than
//! DIAGNOSTICS.SLOW_STATEMENT_MS. A failure of a statement's own SQL (a syntax
//! error, a violated constraint, a conflict) is the client's, returned to
//! it, and is no event. Events carry no row data, but for a slow
//! statement's text, and no wall-clock time: the sink stamps them as it
//! takes them. What is counted (I/O, pool hits) stays in
//! counters, read when wanted.
//!
//! A server tells what it does itself through the database it serves
//! (`Database::tell`): where it listens, that it stops, connections it
//! could not take, TLS and logins that failed. DIAGNOSTICS.LEVEL, the
//! database's, says the least level told: events below it are dropped
//! before any sink sees them.

use std::time::Duration;

use crate::db::Opened;
use crate::error::{Code, SqlError};
use crate::threads::{JobPolicy, ThreadChange};
use crate::value::Value;

/// How much an event matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Something failed that an operator must see to.
    Error,
    /// Something went wrong, and was handled.
    Warning,
    /// The database's life: opened, checkpointed, configured.
    Info,
}

impl Level {
    /// The words DIAGNOSTICS.LEVEL takes, most severe first, in the order
    /// of the levels.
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
    /// A database kept in a directory was opened: created, reopened, or
    /// recovered after a crash, with what recovery did.
    Opened(Opened),
    /// A database kept in a directory was closed cleanly.
    Closed,
    /// A checkpoint was taken: the number taken since the database opened,
    /// and what it took (RULES.md D810).
    CheckpointTaken {
        /// The checkpoints taken since the database opened.
        taken: u64,
        /// How long its steps took, and the pages it wrote.
        took: CheckpointTook,
    },
    /// The database's value of a setting was changed: set, or, for none,
    /// back to its default.
    SettingChanged {
        /// The setting.
        name: String,
        /// Its new value, if it was set.
        value: Option<Value>,
    },
    /// \[EXTENSION\] A user was created, given a new verifier, or dropped:
    /// for an audit of who may connect.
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
    /// to reconfigure to `members`, and committed it (RULES.md D57).
    Reconfigured {
        /// The members, `number=host:port`, by commas.
        members: String,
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
    /// A statement whose work took DIAGNOSTICS.SLOW_STATEMENT_MS or longer: a
    /// call, or a cursor's opening and fetches (`db/slow.rs`). Its text is
    /// as its session gave it, values written in it included; none while
    /// anything of the database is encrypted (RULES.md D56).
    SlowStatement {
        /// Who ran it: its session's authorization identifier.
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
    /// minute, than FILES.MAX_OPEN lets be open: the limit is too low for
    /// its work, each file closed only to be opened again (RULES.md D56).
    /// Told at most once a minute.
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
    /// \[DESIGN\] Every file of the database is in the formats
    /// STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name, the sweep
    /// `turborel-rekey` done and a checkpoint taken after it (RULES.md
    /// D48, `db/rekey.rs`): the keys and encodings named before may be
    /// retired. Told once, until they change again.
    FormatsSettled {
        /// STORAGE.ENCODINGS.
        encodings: String,
        /// The name of the key checksums are made with: STORAGE.CHECKSUM_KEY,
        /// or the key the function was registered with; empty of a
        /// function not keyed.
        checksum_key: String,
    },
    /// \[EXTENSION\] The database's replica, of a group keeping its log
    /// (RULES.md D57), changed: what its consensus reports, and what its
    /// transport does.
    Replica {
        /// What changed.
        change: ReplicaChange,
    },
    /// \[DESIGN\] A server began to take connections (RULES.md D42).
    Listening {
        /// Where: each address, Unix socket's path or named pipe's name.
        addresses: Vec<String>,
    },
    /// \[DESIGN\] A server was told to stop: it takes no connection, and
    /// lets each finish its statement until SERVER.SHUTDOWN_TIMEOUT_MS.
    Stopping {
        /// The connections it had.
        connections: u64,
    },
    /// \[DESIGN\] A server stopping went past SERVER.SHUTDOWN_TIMEOUT_MS, or
    /// was told to stop again: the statements its sessions ran were
    /// cancelled, and its connections closed, their sessions rolled back.
    StopHurried {
        /// The sessions whose statements were cancelled.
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
        /// Who: an address, or `local`.
        peer: String,
        /// Why.
        message: String,
    },
    /// \[DESIGN\] A server took its TLS certificate chain, key and client
    /// authorities again, on SIGHUP or a change of their settings: the
    /// connections after are secured by them.
    TlsReloaded {
        /// The certificate chain's file.
        certificate: String,
    },
    /// \[DESIGN\] A server could not take its TLS files again: it keeps
    /// those it had.
    TlsReloadFailed {
        /// Why.
        message: String,
    },
    /// \[EXTENSION\] A client was refused as the user it named: for an
    /// audit of who tried to connect (RULES.md D43). Never with what it
    /// proved by.
    LoginFailed {
        /// The authorization identifier it named.
        user: String,
        /// Who: an address, or `local`.
        peer: String,
        /// The mechanism of authentication it asked for.
        mechanism: String,
        /// Why, as the client was told.
        message: String,
    },
    /// \[DESIGN\] Connections refused past SERVER.MAX_CONNECTIONS. Told at
    /// most once a minute.
    ConnectionsRefused {
        /// The connections refused since the last told, this one among them.
        refused: u64,
        /// SERVER.MAX_CONNECTIONS.
        limit: u64,
    },
}

/// \[EXTENSION\] What a replica of a group reports (`Event::Replica`,
/// RULES.md D57): its consensus's view changes and refusals, its database
/// serving or stopped, and its transport's links to the other members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplicaChange {
    /// The replica entered `view`, in which `primary` orders records.
    ViewChanged {
        /// The view.
        view: u64,
        /// The member that is its primary.
        primary: u32,
    },
    /// The database serves as primary of `view`.
    Serving {
        /// The view.
        view: u64,
    },
    /// The database stopped serving: deposed, and opened again in place.
    Stopped,
    /// A frame was refused, unread: malformed, or from no member.
    FrameRefused {
        /// The member the transport says sent it.
        from: u32,
        /// Why.
        why: String,
    },
    /// A record was appended while the replica serves as no primary.
    AppendRefused,
    /// The replica's journal held no state, lost or never written: it
    /// recovers from the group before it takes part, and tells the view
    /// it then enters.
    Recovering,
    /// The replica recovered: normal in `view`, holding the log of its
    /// primary `from`, or of its own database as the group's one member.
    Recovered {
        /// The view.
        view: u64,
        /// The member whose log it holds.
        from: u32,
    },
    /// The replica entered `epoch`, whose members are `members`: as it
    /// opens, and at each reconfiguration committed.
    EpochEntered {
        /// The epoch.
        epoch: u64,
        /// Its members, `number=host:port`, by commas.
        members: String,
    },
    /// The replica is no member of the epoch entered, and the new members
    /// hold the state: it takes no further part, its database serving
    /// nothing until the server is stopped.
    Removed,
    /// The transport's link to a member is up: frames reach it.
    Connected {
        /// The member.
        member: u32,
    },
    /// The transport's link to a member went down, or could not be made;
    /// tried again.
    Disconnected {
        /// The member.
        member: u32,
        /// Why.
        why: String,
    },
    /// A connection to the transport's listener was not taken: its TLS
    /// failed, it began with no hello, or named no other member.
    ConnectionRefused {
        /// Where it came from.
        peer: String,
        /// Why.
        why: String,
    },
    /// The database installed a state transfer of the primary's, behind
    /// what the others retain of the log, and holds the log through
    /// `position`.
    StateInstalled {
        /// The position.
        position: u64,
    },
}

/// \[DESIGN\] What a checkpoint took (`Event::CheckpointTaken`, RULES.md
/// D810), in microseconds: whole, and the steps writers feel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckpointTook {
    /// From asked to taken.
    pub micros: u64,
    /// Writers held: from the gate asked shut to opened again, the
    /// engines' capture inside it (steps 1 and 2).
    pub shut_micros: u64,
    /// The checkpoint record logged and synced (step 4).
    pub sync_micros: u64,
    /// The captures made durable, the image recorded, the log truncated
    /// (steps 5 to 7).
    pub finish_micros: u64,
    /// Pages written to the tables file while it was taken: written back,
    /// or captured.
    pub pages: u64,
}

/// \[DESIGN\] Why checkpoints let the log grow (`Event::CheckpointOverdue`).
#[derive(Debug, Clone)]
pub enum Overdue {
    /// Each is refused, with this error: a damaged table (RULES.md D19), a
    /// failed sync of the log (D25), or a failure of its own.
    Refused(SqlError),
    /// They are taken, but an open transaction keeps the log from its
    /// first record, logged this long ago.
    Transaction(Duration),
    /// None is taken: JOBS.POLICY, as it is, leaves them to the program
    /// (MANUAL) or to none (PAUSED), or, AUTOMATIC, its thread is behind.
    NotTaken(JobPolicy),
}

impl Event {
    /// How much the event matters.
    pub fn level(&self) -> Level {
        match self {
            Event::Opened(Opened::Recovered(_))
            | Event::SlowStatement { .. }
            | Event::FilesReopened { .. }
            | Event::CheckpointOverdue { .. }
            | Event::StopHurried { .. }
            | Event::TlsFailed { .. }
            | Event::TlsReloadFailed { .. }
            | Event::LoginFailed { .. }
            | Event::ConnectionsRefused { .. } => Level::Warning,
            Event::AcceptFailed { .. } => Level::Error,
            Event::Replica { change } => match change {
                ReplicaChange::ViewChanged { .. }
                | ReplicaChange::Serving { .. }
                | ReplicaChange::Stopped
                | ReplicaChange::Connected { .. }
                | ReplicaChange::EpochEntered { .. }
                | ReplicaChange::Recovered { .. }
                | ReplicaChange::StateInstalled { .. } => Level::Info,
                ReplicaChange::FrameRefused { .. }
                | ReplicaChange::Recovering
                | ReplicaChange::Removed
                | ReplicaChange::AppendRefused
                | ReplicaChange::Disconnected { .. }
                | ReplicaChange::ConnectionRefused { .. } => Level::Warning,
            },
            Event::Failed(e) => worth(e.code).unwrap_or(Level::Warning),
            Event::Thread { change, .. } => match change {
                ThreadChange::Started | ThreadChange::Stopped => Level::Info,
                ThreadChange::Failed(_) => Level::Warning,
                ThreadChange::Restarted => Level::Error,
            },
            Event::Opened(Opened::Created | Opened::Reopened)
            | Event::Closed
            | Event::CheckpointTaken { .. }
            | Event::FormatsSettled { .. }
            | Event::SettingChanged { .. }
            | Event::UserChanged { .. }
            | Event::OwnerChanged { .. }
            | Event::OwnerKept { .. }
            | Event::Reconfigured { .. }
            | Event::Registered { .. }
            | Event::Listening { .. }
            | Event::Stopping { .. }
            | Event::TlsReloaded { .. } => Level::Info,
        }
    }

    /// The event of failure `e`, if an operator must know of it: one of the
    /// database's making, not of the statement's.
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
/// (`Diagnostics::name`): the group of no built-in setting, so what it
/// declares is never taken for the database's own (RULES.md D36).
pub const DIAGNOSTICS_PLUGIN: &str = "diagnostics_plugin";

/// \[DESIGN\] Where the database's events go: an extension point (RULES.md
/// D40).
///
/// Contract (RULES.md R-SAFE-3):
/// * `event` may be called from several threads at once, by sessions and
///   by the checkpoint thread; it returns soon, keeping or writing the event
///   elsewhere, as a statement waits for it.
/// * It never calls back into the `Database` or its sessions (RULES.md
///   R-ERR-4), and never panics.
pub trait Diagnostics: Send + Sync {
    /// Its name, for its settings: by default `DIAGNOSTICS_PLUGIN`, which
    /// no built-in setting is under (RULES.md D36).
    fn name(&self) -> &'static str {
        DIAGNOSTICS_PLUGIN
    }
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any: declared as the
    /// database is given it (`Database::set_diagnostics`). Default: none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// Takes `event`.
    fn event(&self, event: &Event);
}

/// The sink of a database given none: events are dropped.
pub struct NoDiagnostics;

impl Diagnostics for NoDiagnostics {
    fn event(&self, _event: &Event) {}
}
