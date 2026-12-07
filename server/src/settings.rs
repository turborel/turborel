//! \[DESIGN\] The server's settings (RULES.md D36, D42). They are declared
//! on the database it serves, as a plug-in's are. So they are set, kept and
//! listed as any setting is. The server reads each when it needs it, as
//! each definition's effect says, and records those read as it starts
//! (`mark_started`). So a change of one read later takes effect with no
//! restart. One that cannot be read is read as its default. The native
//! protocol's are in `settings/protocol.rs`, seeding's in `seeding.rs`,
//! those of a replica's links' TLS in `member_tls.rs`, those of what TLS
//! offers in `offered.rs`, a replica's own in `replica.rs`, and a cluster
//! node's in `cluster.rs`. Those that name an address, a file or a target
//! are seen by the owner, and the role that acts on them, alone (RULES.md
//! D3520).

pub mod cluster;
pub mod member_tls;
mod offered;
mod protocol;
mod replica;
pub mod seeding;

use std::num::{NonZeroU32, NonZeroUsize};

use turborel::db::Database;
use turborel::error::Result;
use turborel::settings::{Definition, Effect, Kind, OFF, ON, SWITCHES, SeenBy};
use turborel::value::{Decimal, Value};
use turborel_protocol::{DEFAULT_PORT, MAX_BODY};

pub use member_tls::{REPLICATION_CA, REPLICATION_TLS, REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY};
pub use offered::{TLS_KEY_EXCHANGE, TLS_LEAST_VERSION};
pub use protocol::{COMPRESSION_MIN_BYTES, READ_AFTER, read_after};
pub use replica::replication;

/// Where TCP connections are taken, as hosts or addresses by commas.
pub const HOST: &str = "SERVER.HOST";
/// The TCP port connections are taken at, or 0 for one the system chooses.
pub const PORT: &str = "SERVER.PORT";
/// The Unix socket, or the named pipe on Windows, connections are taken at, if not empty.
pub const SOCKET: &str = "SERVER.SOCKET";
/// Whether TCP connections may, or must, use TLS, as OFF, ON or REQUIRED.
pub const TLS: &str = "SERVER.TLS";
/// The PEM file of the server's certificate chain, its own first.
pub const TLS_CERTIFICATE: &str = "SERVER.TLS_CERTIFICATE";
/// The PEM file of the server's private key.
pub const TLS_KEY: &str = "SERVER.TLS_KEY";
/// The words of `TLS`, for none, offered, or required of TCP clients.
pub const TLS_MODES: &[&str] = &[OFF, ON, TLS_REQUIRED];
/// The word of `TLS` by which TCP clients must use TLS.
pub const TLS_REQUIRED: &str = "REQUIRED";
/// The PEM file of the authorities whose certificates a TLS client may
/// present, to log in by them (`certificate.rs`). If it is empty, none is
/// asked for.
pub const TLS_CLIENT_CA: &str = "SERVER.TLS_CLIENT_CA";
/// Whether SCRAM-SHA-256 is taken over plain TCP, ON or OFF.
pub const SCRAM_WITHOUT_TLS: &str = "SERVER.SCRAM_WITHOUT_TLS";
/// Whether a client of this machine is trusted as who it says, ON or OFF.
pub const TRUST_LOCAL: &str = "SERVER.TRUST_LOCAL";
/// The PBKDF2 iterations of a password's verifier made from the server's
/// start on.
pub const PASSWORD_ITERATIONS: &str = "SERVER.PASSWORD_ITERATIONS";
/// \[DESIGN\] The default of `PASSWORD_ITERATIONS`, the protocol's own,
/// which a client that makes verifiers takes too.
pub const DEFAULT_PASSWORD_ITERATIONS: NonZeroU32 = turborel_protocol::DEFAULT_ITERATIONS;
/// \[DESIGN\] The fewest `PASSWORD_ITERATIONS`, for tests and for machines
/// too slow for more. Below it, a password is too quickly guessed.
pub const MIN_PASSWORD_ITERATIONS: NonZeroU32 = NonZeroU32::new(10_000).unwrap();
/// Statements run at once, at most, which are the workers.
pub const WORKERS: &str = "SERVER.WORKERS";
/// Connections open at once, at most.
pub const MAX_CONNECTIONS: &str = "SERVER.MAX_CONNECTIONS";
/// Connections past `MAX_CONNECTIONS` refused at once, each told why.
pub const MAX_REFUSALS: &str = "SERVER.MAX_REFUSALS";
/// \[DESIGN\] The default of `MAX_REFUSALS`. It is a few, so clients that
/// flood the server hold no more of it than the handshakes of these
/// (RULES.md D55).
pub const DEFAULT_MAX_REFUSALS: usize = 16;
/// The longest message taken from a client, in bytes, read as its
/// connection is taken.
pub const MAX_MESSAGE_BYTES: &str = "SERVER.MAX_MESSAGE_BYTES";
/// The prepared statements a connection holds at once, at most.
pub const MAX_STATEMENTS: &str = "SERVER.MAX_STATEMENTS";
/// \[DESIGN\] The default of `MAX_STATEMENTS`.
pub const DEFAULT_MAX_STATEMENTS: usize = 1024;
/// \[DESIGN\] The longest large object a result sends whole, in octets;
/// a longer one is sent by its locator (RULES.md D79).
pub const LOB_INLINE_BYTES: &str = "SERVER.LOB_INLINE_BYTES";
/// \[DESIGN\] The default of `LOB_INLINE_BYTES`, 64 KiB.
pub const DEFAULT_LOB_INLINE_BYTES: usize = 64 * 1024;
/// \[DESIGN\] The greatest `LOB_INLINE_BYTES`. It is half the longest
/// message by default (`MAX_BODY`), so a row of one is sent.
const MOST_LOB_INLINE_BYTES: i128 = 8 * 1024 * 1024;
/// About how many bytes of rows go in one batch.
pub const BATCH_BYTES: &str = "SERVER.BATCH_BYTES";
/// The milliseconds a connection has, from when it is taken, to be secured
/// and authenticated, the two together, or 0 for no limit.
pub const LOGIN_TIMEOUT_MS: &str = "SERVER.LOGIN_TIMEOUT_MS";
/// \[DESIGN\] The default of `LOGIN_TIMEOUT_MS`, a minute.
pub const DEFAULT_LOGIN_TIMEOUT_MS: usize = 60_000;
/// The milliseconds the server waits on a client, for its next request or
/// to take what it is sent, before it closes the connection, or 0 for no
/// limit.
pub const IDLE_TIMEOUT_MS: &str = "SERVER.IDLE_TIMEOUT_MS";
/// The milliseconds a server told to stop lets its connections finish
/// their statements, before it cancels them and closes the connections, or
/// 0 for no limit.
pub const SHUTDOWN_TIMEOUT_MS: &str = "SERVER.SHUTDOWN_TIMEOUT_MS";
/// \[DESIGN\] The default of `SHUTDOWN_TIMEOUT_MS`, half a minute. So a
/// statement near its end finishes, and a stop asked by a service manager
/// ends before it gives up and kills the server.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: usize = 30_000;
/// The milliseconds the server waits for the next request of a client
/// whose transaction is active, before it closes the connection, the
/// transaction rolled back and its locks let go, or 0 for no limit.
pub const IDLE_IN_TRANSACTION_TIMEOUT_MS: &str = "SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS";
/// Authentications checked at once, at most, apart from `WORKERS`. So
/// clients logging in never hold the workers statements need.
pub const MAX_LOGINS: &str = "SERVER.MAX_LOGINS";
/// \[DESIGN\] The most `MAX_LOGINS`, the blocking threads a server's runtime
/// allows them beside `MAX_WORKERS`. It is fixed as the runtime is made, so
/// it is not a setting (RULES.md D36).
pub const MOST_LOGINS: usize = 64;
/// \[DESIGN\] The default of `MAX_LOGINS`. It is a few, so a flood of logins
/// takes no more than a few processors' time, and each is checked in the
/// time its hashing takes.
pub const DEFAULT_MAX_LOGINS: usize = 4;
/// The longest, in milliseconds, a client's login waits after failed ones
/// from its address, or 0 for no wait.
pub const LOGIN_DELAY_MS: &str = "SERVER.LOGIN_DELAY_MS";
/// \[DESIGN\] The default of `LOGIN_DELAY_MS`, ten seconds, a sixth of
/// `DEFAULT_LOGIN_TIMEOUT_MS`. So a delayed client still has time to log in.
pub const DEFAULT_LOGIN_DELAY_MS: usize = 10_000;
/// The milliseconds a TCP connection is idle before the system probes
/// whether its client is still there, or 0 for the system's own.
pub const KEEPALIVE_IDLE_MS: &str = "SERVER.KEEPALIVE_IDLE_MS";
/// The milliseconds between the system's probes of a TCP connection's
/// client, unanswered, or 0 for the system's own.
pub const KEEPALIVE_INTERVAL_MS: &str = "SERVER.KEEPALIVE_INTERVAL_MS";
/// The probes unanswered after which the system closes a TCP connection,
/// or 0 for the system's own.
pub const KEEPALIVE_PROBES: &str = "SERVER.KEEPALIVE_PROBES";
/// \[DESIGN\] The most of `KEEPALIVE_IDLE_MS` and `KEEPALIVE_INTERVAL_MS`.
/// It is Linux's most, 32767 seconds (`MAX_TCP_KEEPIDLE` and
/// `MAX_TCP_KEEPINTVL` in its `include/net/tcp.h`).
const MOST_KEEPALIVE_MS: i128 = 32_767_000;
/// \[DESIGN\] The most `KEEPALIVE_PROBES`, Linux's most (`MAX_TCP_KEEPCNT`
/// in its `include/net/tcp.h`). Windows takes 255.
const MOST_KEEPALIVE_PROBES: i128 = 127;

/// \[EXTENSION\] This node's number among the members of its database's
/// replica group (RULES.md D57), or 0 if the database is not replicated.
pub const REPLICA: &str = "REPLICATION.REPLICA";
/// \[EXTENSION\] The members of the group, by commas. Each is its number,
/// `=`, and the host and port its replica takes frames at.
pub const MEMBERS: &str = "REPLICATION.MEMBERS";
/// \[EXTENSION\] Where this node takes the members' frames, or where its
/// own member in `MEMBERS` says if empty.
pub const LISTEN: &str = "REPLICATION.LISTEN";
/// \[EXTENSION\] The milliseconds between the ticks of the replica's
/// consensus. Its heartbeats and timeouts count in them.
pub const TICK_MS: &str = "REPLICATION.TICK_MS";
/// \[EXTENSION\] The bytes of the group's log a replica keeps before its
/// database's last checkpoint at least (log retention).
pub const RETAIN_BYTES: &str = "REPLICATION.RETAIN_BYTES";
/// \[EXTENSION\] The bytes each link between members holds of frames
/// waiting that no newer frame replaces, of a part's message read in
/// pieces, and of the inbox for each member, or 0 for what a link at
/// `replication::LINK_RATE` carries between two heartbeats (RULES.md
/// D3921).
pub const LINK_BYTES: &str = "REPLICATION.LINK_BYTES";
/// \[DESIGN\] The most `LINK_BYTES`, a gibibyte, four times the most bytes
/// a frame carries (`MAX_FRAME`), past which a link's bytes would take
/// the default memory budget whole (RULES.md D3921).
const MOST_LINK_BYTES: i128 = 1 << 30;
/// \[DESIGN\] The default of `RETAIN_BYTES`, 256 MiB, a few of the log's
/// segments. So a backup down for a short while catches up from the log.
pub const DEFAULT_RETAIN_BYTES: usize = 256 * 1024 * 1024;
/// \[DESIGN\] The default of `TICK_MS`, a tenth of a second. So by VR's
/// ticks (`vr::HEARTBEAT_TICKS`, `vr::VIEW_TIMEOUT_TICKS`) a view change
/// begins about a second after the primary is lost.
pub const DEFAULT_TICK_MS: usize = 100;
/// \[DESIGN\] (RULES.md D3941) The fewest `TICK_MS`. A tick is a sleep of
/// the runtime's timer, whose granularity is a millisecond, so a tick of
/// ten errs by a tenth at most, and a shorter one by more. Ten also leaves
/// the view timeout (`vr::VIEW_TIMEOUT_TICKS` ticks) a tenth of a second,
/// above a round trip and a log's flush on a local network.
const MIN_TICK_MS: i128 = 10;
/// \[DESIGN\] (RULES.md D3941) The most `TICK_MS`, a minute, so a lost
/// primary is replaced within `vr::VIEW_TIMEOUT_TICKS` minutes. It bounds a
/// setting's range and no workload's best lies past it.
const MOST_TICK_MS: i128 = 60_000;

/// \[DESIGN\] The most workers, the blocking threads a server's runtime
/// allows. It is fixed as the runtime is made, so not a setting (RULES.md D36).
pub const MAX_WORKERS: usize = 1024;
/// \[DESIGN\] The default workers for each processor the process may run on
/// (RULES.md D2520). Four let clients past the processors run as they come,
/// not queue for a permit, and keep statements at once and memory bounded.
pub const WORKERS_PER_PROCESSOR: usize = 4;
/// \[DESIGN\] The default host, this machine only, until the operator says.
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// \[DESIGN\] The default limit of connections.
pub const DEFAULT_MAX_CONNECTIONS: usize = 100;
/// \[DESIGN\] The default batch of rows, about 64 KiB.
pub const DEFAULT_BATCH_BYTES: usize = 64 * 1024;
/// \[DESIGN\] The shortest limit of messages, for any but a statement or row.
const MIN_MESSAGE_BYTES: i128 = 1024;
/// \[DESIGN\] The longest text of a host list or a socket's path.
const MAX_TEXT: usize = 1024;

fn whole(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX), 0))
}

/// A setting of the server's, not a session's.
fn setting(name: &str, kind: Kind, default: Value, effect: Effect, doc: &str) -> Definition {
    Definition { name: name.into(), kind, default, per_session: false, node: false, effect, doc: doc.into(), seen_by: SeenBy::Everyone }
}

/// A setting of the node's (RULES.md D36, D57). It is never logged, and is
/// given as the node starts.
fn node(name: &str, kind: Kind, default: Value, doc: &str) -> Definition {
    Definition { node: true, effect: Effect::Start, ..setting(name, kind, default, Effect::Start, doc) }
}

/// \[EXTENSION\] `definition` made the node's, as a setting of where and
/// how the server takes its connections is (RULES.md D4103). Its value
/// names this node's own address or files, or how its transport carries a
/// client, so it never rides a database's log to another node.
fn own(definition: Definition) -> Definition {
    Definition { node: true, ..definition }
}

/// \[EXTENSION\] A setting of the node's that names the members of its
/// group or the nodes of its cluster, or a file or target they are secured
/// or seeded by, so its value is seen by the owner and a holder of
/// REPLICATION_ADMIN alone (RULES.md D3520).
fn addressed(name: &str, kind: Kind, default: Value, doc: &str) -> Definition {
    Definition { seen_by: SeenBy::Replication, ..node(name, kind, default, doc) }
}

/// A whole-number setting from `min` to `max`, read as each connection is
/// taken.
fn connected(name: &str, (min, max): (i128, i128), default: usize, doc: &str) -> Definition {
    setting(name, Kind::Integer { min, max }, whole(default), Effect::Connection, doc)
}

/// A whole-number setting from `min` to `max`, read as it is needed.
fn limit(name: &str, (min, max): (i128, i128), default: usize, doc: &str) -> Definition {
    setting(name, Kind::Integer { min, max }, whole(default), Effect::Statement, doc)
}

/// The server's settings, as `declare` declares them. So a program knows
/// their names before it makes a server, as `turboreld` does to check a
/// configuration file's.
pub fn definitions() -> Vec<Definition> {
    let mut all = Vec::from(started());
    all.extend(limits());
    all.extend(waits());
    all.extend(proofs());
    all.extend(offered::definitions());
    all.extend(kept_alive());
    all.extend(node_settings());
    all.extend(protocol::definitions());
    all.push(crate::told::definition());
    all
}

/// The node's settings, those of `replication`, of its links' TLS and of
/// its seeding.
fn node_settings() -> impl Iterator<Item = Definition> {
    replication().into_iter().chain(member_tls::definitions()).chain(seeding::definitions()).chain(cluster::definitions())
}

/// \[EXTENSION\] Declares the replica's settings on `db` not yet declared,
/// before its database is opened, which reads them (`replication::prepare`).
///
/// # Errors
///
/// `Database::declare_setting`'s.
pub fn declare_replication(db: &Database) -> Result<()> {
    for definition in node_settings() {
        if db.setting(&definition.name).is_err() {
            db.declare_setting(definition)?;
        }
    }
    Ok(())
}

/// TCP keepalive's times, read as each connection is taken
/// (`keepalive.rs`). A change is taken for the connections after. They
/// are the node's transport's, so the node's (RULES.md D4103).
fn kept_alive() -> [Definition; 3] {
    [
        own(connected(
            KEEPALIVE_IDLE_MS,
            (0, MOST_KEEPALIVE_MS),
            0,
            "The milliseconds a TCP connection is idle before the system probes whether its client is still there, rounded up to whole seconds. Zero means the system's own.",
        )),
        own(connected(
            KEEPALIVE_INTERVAL_MS,
            (0, MOST_KEEPALIVE_MS),
            0,
            "The milliseconds between the system's probes of a TCP connection's client, unanswered, rounded up to whole seconds. Zero means the system's own.",
        )),
        own(connected(
            KEEPALIVE_PROBES,
            (0, MOST_KEEPALIVE_PROBES),
            0,
            "The probes unanswered after which the system closes a TCP connection, its transaction rolled back. Zero means the system's own.",
        )),
    ]
}

/// \[EXTENSION\] A file of TLS's, one of the operator's settings, taken
/// again for the connections after a change. It names a file, so its value
/// is seen by the owner and a holder of OPERATOR alone (RULES.md D3520),
/// and is the node's (D4103).
fn tls_file(name: &str, doc: &str) -> Definition {
    let file = setting(name, Kind::Text { max: MAX_TEXT }, Value::Char(String::new().into()), Effect::Connection, doc);
    Definition { seen_by: SeenBy::Operator, ..own(file) }
}

/// \[EXTENSION\] A setting read as the server starts that names where it
/// listens, an address or a file, so its value is the owner's alone to
/// see (RULES.md D3520) and the node's (D4103).
fn listened((name, kind, default): (&str, Kind, Value), doc: &str) -> Definition {
    Definition { seen_by: SeenBy::Owner, ..node(name, kind, default, doc) }
}

/// TLS's files and what clients prove themselves by, read as each connection
/// is secured or authenticated, a change taken for those after (`tls.rs`).
fn proofs() -> [Definition; 4] {
    [
        tls_file(TLS_CERTIFICATE, "The PEM file of the server's certificate chain, taken again for the connections after a change."),
        tls_file(TLS_KEY, "The PEM file of the server's private key, taken again for the connections after a change."),
        tls_file(
            TLS_CLIENT_CA,
            "The PEM file of the authorities whose certificates a TLS client may present to log in by; none asked for if empty. SIGHUP takes it again from the configuration file if the file names it.",
        ),
        setting(
            SCRAM_WITHOUT_TLS,
            Kind::Choice(SWITCHES),
            Value::Char(OFF.into()),
            Effect::Connection,
            "Whether SCRAM-SHA-256 is taken over plain TCP (ON), where an eavesdropper may guess the password from the exchange, or only over TLS, a Unix socket or a named pipe (OFF).",
        ),
    ]
}

/// The settings read as the server starts. They say where it listens, TLS,
/// who it trusts, and its passwords' iterations. Where it listens and its
/// TLS are the node's (RULES.md D4103). Who it trusts and the iterations
/// are the database's, as its users are.
fn started() -> [Definition; 6] {
    let text = Kind::Text { max: MAX_TEXT };
    [
        listened((HOST, text.clone(), Value::Char(DEFAULT_HOST.into())), "Hosts or addresses, by commas, where TCP connections are taken."),
        listened(
            (PORT, Kind::Integer { min: 0, max: i128::from(u16::MAX) }, whole(usize::from(DEFAULT_PORT))),
            "The TCP port connections are taken at.",
        ),
        listened((SOCKET, text, Value::Char(String::new().into())), "The Unix socket or named pipe taken at, unless empty."),
        node(TLS, Kind::Choice(TLS_MODES), Value::Char(OFF.into()), "Whether TCP connections may use TLS (ON), or must (REQUIRED)."),
        setting(
            TRUST_LOCAL,
            Kind::Choice(SWITCHES),
            Value::Char(OFF.into()),
            Effect::Start,
            "Whether a client of this machine is trusted as who it says (ON), or proves it as every other does (OFF).",
        ),
        setting(
            PASSWORD_ITERATIONS,
            Kind::Integer { min: i128::from(MIN_PASSWORD_ITERATIONS.get()), max: i128::from(u32::MAX) },
            whole(usize::try_from(DEFAULT_PASSWORD_ITERATIONS.get()).unwrap_or(usize::MAX)),
            Effect::Start,
            "The PBKDF2 iterations of a password's verifier made from the start on.",
        ),
    ]
}

/// The limits, read as statements and connections begin.
fn limits() -> [Definition; 8] {
    let processors = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let most = i128::from(u32::MAX);
    [
        limit(
            WORKERS,
            (1, i128::try_from(MAX_WORKERS).unwrap_or(most)),
            processors.saturating_mul(WORKERS_PER_PROCESSOR).min(MAX_WORKERS),
            "Statements the server runs at once, at most; a worker waiting on its client for the next request runs none, nor does a commit waiting for the log's sync or a statement waiting for a lock.",
        ),
        limit(MAX_CONNECTIONS, (1, most), DEFAULT_MAX_CONNECTIONS, "Connections the server takes at once, at most."),
        limit(
            MAX_REFUSALS,
            (0, most),
            DEFAULT_MAX_REFUSALS,
            "Connections past SERVER.MAX_CONNECTIONS the server refuses at once, each told why (SQLSTATE 08004) once its TLS, if any, is begun; one past these is closed at once, told nothing.",
        ),
        limit(MAX_STATEMENTS, (1, most), DEFAULT_MAX_STATEMENTS, "Prepared statements a connection holds at once, at most."),
        setting(
            MAX_MESSAGE_BYTES,
            Kind::Integer { min: MIN_MESSAGE_BYTES, max: most },
            whole(usize::try_from(MAX_BODY).unwrap_or(usize::MAX)),
            Effect::Connection,
            "The longest message, in bytes, the server takes from a client, read as the client's connection is taken.",
        ),
        limit(BATCH_BYTES, (1, most), DEFAULT_BATCH_BYTES, "About how many bytes of rows the server sends in one batch."),
        limit(
            LOB_INLINE_BYTES,
            (0, MOST_LOB_INLINE_BYTES),
            DEFAULT_LOB_INLINE_BYTES,
            "The longest large object, in octets, a result sends whole; a longer one is sent by its locator, which the client reads a chunk at a time.",
        ),
        limit(
            MAX_LOGINS,
            (1, i128::try_from(MOST_LOGINS).unwrap_or(most)),
            DEFAULT_MAX_LOGINS,
            "Authentications the server checks at once, at most, apart from its statements' workers.",
        ),
    ]
}

/// The waits' limits, in milliseconds, read as they begin.
fn waits() -> [Definition; 5] {
    let most = i128::from(u32::MAX);
    [
        limit(
            LOGIN_TIMEOUT_MS,
            (0, most),
            DEFAULT_LOGIN_TIMEOUT_MS,
            "The milliseconds a connection has, from when it is taken, to begin TLS and authenticate, the two together, before it is closed. Zero means no limit.",
        ),
        limit(
            IDLE_TIMEOUT_MS,
            (0, most),
            0,
            "The milliseconds the server waits on a client, for its next request or to take what it is sent, before it closes the connection, its transaction rolled back. Zero means no limit.",
        ),
        limit(
            SHUTDOWN_TIMEOUT_MS,
            (0, most),
            DEFAULT_SHUTDOWN_TIMEOUT_MS,
            "The milliseconds a server told to stop lets each connection finish its statement, before it cancels the statements and closes the connections, their transactions rolled back. Zero means no limit.",
        ),
        limit(
            IDLE_IN_TRANSACTION_TIMEOUT_MS,
            (0, most),
            0,
            "The milliseconds the server waits for the next request of a client in a transaction before it closes the connection, the transaction rolled back and its locks let go. Zero means no limit.",
        ),
        limit(
            LOGIN_DELAY_MS,
            (0, most),
            DEFAULT_LOGIN_DELAY_MS,
            "The longest, in milliseconds, a login waits after failed ones from its client's address. Zero means no wait.",
        ),
    ]
}

/// Declares the server's settings on `db` that are not declared already,
/// as a database may be served again, with SERVER.WORKERS following (D2520).
///
/// # Errors
///
/// `Database::declare_setting`'s and `Database::follow_processors`'.
pub fn declare(db: &Database) -> Result<()> {
    for definition in definitions() {
        if db.setting(&definition.name).is_err() {
            db.declare_setting(definition)?;
        }
    }
    db.follow_processors(WORKERS, WORKERS_PER_PROCESSOR, MAX_WORKERS)
}

/// `db`'s value of the setting `name`, declared by `declare`. It is its
/// default if it cannot be read, as when the database is closed, so that a
/// limit is never quietly another than the one declared.
fn value(db: &Database, name: &str) -> Option<Value> {
    db.setting(name).ok().or_else(|| definitions().into_iter().find(|d| d.name == name).map(|d| d.default))
}

/// `db`'s value of the whole-number setting `name`, declared by `declare`.
/// It is its default if it cannot be read (`value`), and 0 if it is no
/// setting of the server's.
pub fn count(db: &Database, name: &str) -> usize {
    match value(db, name) {
        Some(Value::Exact(d)) => usize::try_from(d.units).unwrap_or(usize::MAX),
        Some(
            Value::Approx(_)
            | Value::DecFloat(_)
            | Value::Char(_)
            | Value::Null
            | Value::Binary(_)
            | Value::Bool(_)
            | Value::Datetime(_)
            | Value::Interval(_)
            | Value::Array(_)
            | Value::Multiset(_)
            | Value::Structured(_)
            | Value::Reference(_)
            | Value::Json(_)
            | Value::Row(_)
            | Value::Lob(_)
            | Value::Extension(_)
            | Value::Xml(_),
        )
        | None => 0,
    }
}

/// `db`'s value of the setting `name`, declared by `declare`, as
/// milliseconds. It is none if it is 0, which is no limit.
pub fn millis(db: &Database, name: &str) -> Option<std::time::Duration> {
    let n = count(db, name);
    (n > 0).then(|| std::time::Duration::from_millis(u64::try_from(n).unwrap_or(u64::MAX)))
}

/// `db`'s value of the text setting `name`, declared by `declare`. It is its
/// default if it cannot be read (`value`), and empty if it is no setting of
/// the server's.
pub fn text(db: &Database, name: &str) -> String {
    match value(db, name) {
        Some(Value::Char(s)) => s.to_string(),
        Some(
            Value::Exact(_)
            | Value::Approx(_)
            | Value::DecFloat(_)
            | Value::Null
            | Value::Binary(_)
            | Value::Bool(_)
            | Value::Datetime(_)
            | Value::Interval(_)
            | Value::Array(_)
            | Value::Multiset(_)
            | Value::Structured(_)
            | Value::Reference(_)
            | Value::Json(_)
            | Value::Row(_)
            | Value::Lob(_)
            | Value::Extension(_)
            | Value::Xml(_),
        )
        | None => String::new(),
    }
}

/// Records `db`'s values of the server's settings read as it starts as
/// those it started with, as it starts listening. So
/// INFORMATION_SCHEMA.SETTINGS shows one set since as waiting for a restart
/// (RULES.md D36).
///
/// # Errors
///
/// `Database::settings_started`'s.
pub fn mark_started(db: &Database) -> Result<()> {
    let names: Vec<String> = definitions().into_iter().filter(|d| d.effect == Effect::Start).map(|d| d.name).collect();
    db.settings_started(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

// Unit tests of the settings read when they cannot be (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D36, D42. A setting of the server's that
    /// cannot be read, as of a database it was never declared on, is read
    /// as its default, and one that is none of the server's as nothing.
    /// Regression test (R-TEST-7). It was read as 1, which made the
    /// server's limits, as of connections, 1.
    #[test]
    fn a_setting_not_read_is_its_default() {
        let db = Database::new();
        assert_eq!(count(&db, MAX_CONNECTIONS), DEFAULT_MAX_CONNECTIONS);
        assert_eq!(millis(&db, LOGIN_TIMEOUT_MS), Some(std::time::Duration::from_secs(60_u64)));
        assert_eq!(text(&db, HOST), DEFAULT_HOST);
        assert_eq!((count(&db, "SERVER.NO_SUCH"), text(&db, "SERVER.NO_SUCH")), (0, String::new()));
        declare(&db).unwrap();
        db.set_setting(MAX_CONNECTIONS, &whole(7)).unwrap();
        assert_eq!(count(&db, MAX_CONNECTIONS), 7);
    }
}
