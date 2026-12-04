//! \[DESIGN\] `turboreld`, the Turborel server's program (RULES.md D42). It is its command line, and a server run from it until it
//! is told to stop, then the database closed. It is a library, `main.rs` its one caller, so tests reach all of it. The server itself
//! is `turborel_server`'s, for any program to run.
//!
//! Where the server listens and its limits are the database's settings (RULES.md D36), as all its configuration is. `--set
//! NAME=VALUE` sets one as the program starts, kept with the database as any setting is. `--config FILE` sets those a file gives, in
//! a subset of TOML, before (`config_file.rs`).
//!
//! On Unix, SIGTERM, as Ctrl-C everywhere, stops the server, and a second hurries it (`Server::serve_until`). SIGHUP opens the
//! `--log` file again, for a rotation that has moved it away. It also takes TLS's certificate, key and client authorities again
//! (`Tls::reload`), for a certificate renewed in place. Windows has no SIGHUP. A log there is rotated with the server stopped, and
//! TLS's files are taken again as their settings change, as everywhere.
//!
//! Clients prove who they are by `password`, `scram-sha-256`, `scram-sha-256-plus` or `certificate`, or, with SERVER.TRUST_LOCAL ON,
//! are trusted on this machine.
//!
//! It serves the databases SERVER.DATABASES lists beside its own, each opened from its directory as a database of its own
//! (`served.rs`, RULES.md D1551). Their budgets follow the container's memory limit, and memory freed is given back (`memory.rs`,
//! RULES.md D2964).

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};
use std::task::Poll;

use turborel::db::Database;
use turborel::settings::Effect;
use turborel::value::{Decimal, Value};
use turborel_aes::{AesGcm, ChaCha20Poly1305, HmacSha256, Sha256, Sha512};
use turborel_lz4::Lz4;
use turborel_simd::Simd;

use tokio::runtime::Runtime;
use turborel_server::auth::{Authenticator, Trust};
use turborel_server::certificate::Certificate;
use turborel_server::listening;
use turborel_server::log::Lines;
use turborel_server::native::Native;
use turborel_server::password::{Password, Pbkdf2};
use turborel_server::replication;
use turborel_server::scram::Scram;
use turborel_server::server::{Protocol, Server};
use turborel_server::settings::{self, TRUST_LOCAL};

/// The usage text.
pub const USAGE: &str = "usage: turboreld (--dir PATH | --memory) [options]
       turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... [--password-file FILE] user COMMAND
       turboreld --dir PATH [--keys DIR] reseal AUTH.TABLE
       turboreld --dir PATH [--keys DIR] rekey
       turboreld --dir PATH [--keys DIR] --restore TARGET [--backup ID] [--archive TARGET]
                 [--until-time 'YYYY-MM-DD HH:MM:SS' | --until-lsn N | --until-point NAME]
       turboreld [--keys DIR] --verify-backup TARGET [--backup ID]

  --dir PATH             serve the database kept in PATH, created if there is none
  --memory               serve a database kept nowhere, lost when the server stops
  --owner NAME           make NAME the first user and owner of a database that has
                         none, as one this run creates, the password typed or read
                         from standard input; a database that has one keeps it
  --password-file FILE   read the password of --owner, user add or user password from
                         FILE: all of it, but one line end at its close
  --set NAME=VALUE       set the database's setting NAME as the server starts, kept
                         with the database; more than once for more
  --config FILE          set the database's settings FILE gives, in a subset of TOML, as
                         --set does; a setting --set gives too is set as --set gives it
  --log FILE             append the diagnostics, a line of JSON each, to FILE
                         (default: standard error)
  --keys DIR             the encryption keys: a file in DIR each, named as the key,
                         of 64 hexadecimal digits (openssl rand -hex 32)
  --checksum-key NAME    the key of --keys that HMAC-SHA-256 checksums are keyed by
  --help                 print this
  --version              print the release

User commands, on a database no server holds; a password is typed, or read from
standard input or --password-file:
  user add NAME [--owner | --monitor]
                            a user, the database's owner, or granted MONITOR, if asked
  user password NAME        a user's new password
  user drop NAME            drop a user
  user owner NAME           make a user the database's owner
  user grant NAME ROLE      grant a user MONITOR or BACKUP, the owner making the role if missing
  user list                 every user, the owner marked

A table's rows sealed again, through the encodings it names now, on a database no
server holds: then a key it named before may be retired:
  reseal AUTH.TABLE
The database's files written again, at once, in the formats STORAGE.ENCODINGS and
STORAGE.CHECKSUM_KEY name now, on a database no server holds (a server does it in its
own time, at STORAGE.REKEY_BYTES_PER_SECOND): then the keys named before may be retired:
  rekey

A backup of TARGET, a directory or scheme:rest, restored into a new PATH, or only checked.
Either takes the backup --backup names. Otherwise --verify-backup takes the newest, and
--restore the newest that ended before its --until point, or the newest for none, and says
which and why. A point before the backup's end, or that the archive does not reach, is
refused with SQLSTATE TBB02 and nothing is restored. Restores at once through one archive
each begin a timeline of their own. One with no --archive claims its timeline as it first
archives, and archives nothing where another database holds it (SQLSTATE TBB03).

The server's settings, beside the database's:
  SERVER.HOST            hosts or addresses, by commas, to take TCP connections at
                         (default 127.0.0.1; empty for none)
  SERVER.PORT            their port (default 7422; 0 for one the system chooses)
  SERVER.SOCKET          a Unix socket, on Windows a named pipe, to take connections at
                         (default none)
  SERVER.DATABASES       the databases served beside this one, NAME=DIRECTORY by commas,
                         each with its own turboreld.toml if it has one (default none)
  SERVER.TLS             OFF, ON (TLS offered on the TCP port) or REQUIRED (default OFF)
  SERVER.TLS_CERTIFICATE the PEM file of the server's certificate chain
  SERVER.TLS_KEY         the PEM file of the server's private key
  SERVER.TLS_CLIENT_CA   the PEM file of the authorities whose certificates clients
                         may present to log in by (default none)
  SERVER.TLS_LEAST_VERSION  1.3, TLS 1.3 alone, or 1.2 for TLS 1.2 too (default 1.3)
  SERVER.TLS_KEY_EXCHANGE  the key exchange groups by commas, in order (default
                         X25519MLKEM768,X25519,SECP256R1,SECP384R1)
  SERVER.SCRAM_WITHOUT_TLS  ON: take SCRAM-SHA-256 over plain TCP too (default OFF)
  SERVER.WORKERS         statements run at once (default: one per processor)
  SERVER.LOGIN_TIMEOUT_MS  milliseconds a client has to begin TLS and authenticate
                         (default 60000; 0 for no limit)
  SERVER.MAX_LOGINS      authentications checked at once, apart from the workers (default 4)
  SERVER.LOGIN_DELAY_MS  the longest a login waits after failed ones from its address
                         (default 10000; 0 for no wait)
  SERVER.IDLE_TIMEOUT_MS milliseconds the server waits on a client, for a request or to
                         take its rows, before closing it and rolling it back (default 0, none)
  SERVER.SHUTDOWN_TIMEOUT_MS  milliseconds a server told to stop lets statements finish,
                         before it cancels them (default 30000; 0 for no limit)
  SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS  milliseconds the server waits for a request of a
                         client in a transaction, before closing it and rolling it back
                         (default 0, none)
  SERVER.KEEPALIVE_IDLE_MS  milliseconds a TCP connection is idle before the system
                         probes its client (default 0, the system's own)
  SERVER.KEEPALIVE_INTERVAL_MS  milliseconds between probes unanswered (default 0,
                         the system's own)
  SERVER.KEEPALIVE_PROBES  probes unanswered before the connection is closed
                         (default 0, the system's own)
  SERVER.MAX_CONNECTIONS connections taken at once (default 100)
  SERVER.MAX_REFUSALS    connections past those refused at once, told why; past these,
                         closed untold (default 16)
  SERVER.MAX_MESSAGE_BYTES  the longest message taken from a client (default 16 MiB)
  SERVER.COMPRESSION_MIN_BYTES  the shortest message compressed (default 1024; 0 grants none)
  SERVER.MAX_STATEMENTS  prepared statements a connection holds at once (default 1024)
  SERVER.BATCH_BYTES     about how many bytes of rows go in a batch (default 64 KiB)
  SERVER.LOB_INLINE_BYTES  the longest large object a result sends whole; a longer one
                         goes by its locator (default 64 KiB)
  SERVER.TRUST_LOCAL     OFF: every client proves who it is (default);
                         ON: trust a client of this machine as who it says
  SERVER.PASSWORD_ITERATIONS  PBKDF2 iterations of a password made (default 600000)

The database's files, fixed when it is created: --set them as it is:
  STORAGE.PAGE_BYTES     the bytes of a page of its data file, a power of two (default 8192)
  STORAGE.CHECKSUM       the hash function its files are checksummed with (default CRC-32/ISCSI;
                         SHA-256, or HMAC-SHA-256 keyed by --checksum-key)
  LOG.SEGMENT_BYTES      the bytes of a segment of its log (default 64 MiB)
  STORAGE.POOL_BYTES     the bytes of its buffer pool, as it opens (default 128 MiB)
Its files' formats from now on, changed at any time, SET DATABASE or --set:
  STORAGE.ENCODINGS      the encodings its files pass through, by commas: LZ4, and
                         AES-256-GCM:KEY or ChaCha20-Poly1305:KEY with a key of --keys
                         (default none); what was written through others before is
                         read through them while --keys holds their keys
  STORAGE.CHECKSUM_KEY   the key of --keys HMAC-SHA-256 keys its checksums by from now
                         on (default --checksum-key)

Clients prove who they are by a user's password, sent or proved by SCRAM-SHA-256, over
TLS, a Unix socket or a named pipe only, or by a certificate of SERVER.TLS_CLIENT_CA's authorities
whose common name is the user's; with SERVER.TRUST_LOCAL ON, a client of this machine is
trusted instead. The database's
owner manages users in SQL (CREATE USER, ALTER USER, DROP USER), and sets the database's
settings, the server's among them, on a running server: SET DATABASE NAME = VALUE.
Ctrl-C, or SIGTERM on Unix, stops the server: each connection finishes its statement,
then the database is closed. Past SERVER.SHUTDOWN_TIMEOUT_MS milliseconds (default 30000;
0 for no limit), or at a second Ctrl-C or SIGTERM, running statements are cancelled
and connections closed, rolled back. SIGHUP (Unix) opens the --log file again, as
a log rotation asks, and takes TLS's files again, for the connections after.
A table's rows may pass through encodings of their own, compressed or encrypted:
CREATE TABLE ... WITH (ENCODINGS = 'LZ4,AES-256-GCM:KEY'), or ALTER TABLE ... SET (...);
rows written before keep theirs until the table is resealed.
An encrypted table is indexed only where STORAGE.ENCODINGS encrypts the files too.";

/// Where the database is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Store {
    /// In a directory.
    Dir(PathBuf),
    /// Nowhere.
    Memory,
}

/// What the command line asks for.
#[derive(Debug, Clone)]
pub enum Command {
    /// The usage text.
    Help,
    /// The release, as `turborel::product` gives it.
    Version,
    /// A server.
    Serve(Config),
    /// A user command, on the database's directory (`users.rs`).
    User(Config, UserCommand),
    /// A table's rows sealed again, on the database's directory
    /// (`reseal.rs`), and the table, as written.
    Reseal(Config, String),
    /// The database's files written again in the formats its settings
    /// name now (`rekey.rs`).
    Rekey(Config),
    /// A backup restored or verified (`backup.rs`).
    Backup(Config, BackupCommand),
}

/// A server's configuration, from the command line.
#[derive(Debug, Clone)]
pub struct Config {
    /// Where the database is kept.
    pub store: Store,
    /// Settings to set as the server starts, by name and value.
    pub settings: Vec<(String, Value)>,
    /// The configuration file of more settings to set, if any
    /// (`config_file.rs`).
    pub file: Option<PathBuf>,
    /// The file the diagnostics are appended to, none for standard error.
    pub log: Option<PathBuf>,
    /// The directory of the encryption keys, if any.
    pub keys: Option<PathBuf>,
    /// The owner made of a database that has none as it is served, if any
    /// (`users.rs`).
    pub owner: Option<Owner>,
    /// The file a password is read from, if any (`password_file.rs`).
    pub password_file: Option<PathBuf>,
    /// The key of `keys` HMAC-SHA-256 is keyed by, if any.
    pub checksum_key: Option<String>,
}

/// What the command line `args`, without the program's name, asks for.
///
/// # Errors
///
/// What is wrong with it, for the operator.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let (mut store, mut settings, mut action) = (None, Vec::new(), None);
    let (mut log, mut keys, mut owner, mut checksum_key, mut file) = (None, None, None, None, None::<PathBuf>);
    let mut password_file = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" => return Ok(Command::Help),
            "--version" => return Ok(Command::Version),
            "--dir" => store = once(store.is_some(), Store::Dir(PathBuf::from(value()?)))?,
            "--memory" => store = once(store.is_some(), Store::Memory)?,
            "--set" => settings.push(setting(value()?)?),
            "--config" => file = one_file(file.is_some(), value()?)?,
            "--log" => log = Some(PathBuf::from(value()?)),
            "--keys" => keys = Some(PathBuf::from(value()?)),
            "--owner" => owner = Some(Owner { name: value()?.clone(), password: None }),
            "--password-file" => password_file = Some(PathBuf::from(value()?)),
            "--checksum-key" => checksum_key = Some(value()?.clone()),
            "user" | "reseal" | "rekey" | "--restore" | "--verify-backup" => {
                action = Some(parse_action(arg, rest.as_slice())?);
                break;
            }
            other => return Err(format!("{other} is not an option\n\n{USAGE}")),
        }
    }
    let store = match (store, &action) {
        (None, Some(Action::Backup(BackupCommand::Verify { .. }))) => Store::Memory,
        (store, _) => store.ok_or_else(|| format!("name --dir or --memory\n\n{USAGE}"))?,
    };
    if owner.is_some() && action.is_some() {
        return Err("--owner makes the owner as the server starts: a command on the directory makes one by user add NAME --owner".into());
    }
    if password_file.is_some() && !(owner.is_some() || action.as_ref().is_some_and(Action::takes_password)) {
        return Err("--password-file gives the password of --owner, user add or user password".into());
    }
    let config = Config { store, settings, file, log, keys, owner, password_file, checksum_key };
    Ok(match action {
        None => Command::Serve(config),
        Some(Action::User(command)) => Command::User(config, command),
        Some(Action::Reseal(table)) => Command::Reseal(config, table),
        Some(Action::Rekey) => Command::Rekey(config),
        Some(Action::Backup(command)) => Command::Backup(config, command),
    })
}

/// A command on the database's directory, or on a backup, not a server.
enum Action {
    User(UserCommand),
    Reseal(String),
    Rekey,
    Backup(BackupCommand),
}

impl Action {
    /// Whether it reads a password (RULES.md D1449).
    fn takes_password(&self) -> bool {
        match self {
            Action::User(command) => command.takes_password(),
            Action::Reseal(_) | Action::Rekey | Action::Backup(_) => false,
        }
    }
}

/// The action the word `word`, `rest` after it, asks for.
fn parse_action(word: &str, rest: &[String]) -> Result<Action, String> {
    Ok(match word {
        "user" => Action::User(parse_user(rest)?),
        "reseal" => Action::Reseal(parse_reseal(rest)?),
        "rekey" => rest.first().map_or(Ok(Action::Rekey), |extra| Err(format!("rekey takes nothing, not {extra}")))?,
        _ => Action::Backup(parse_backup(word, rest)?),
    })
}

/// `store`, unless one was `named` already.
fn once(named: bool, store: Store) -> Result<Option<Store>, String> {
    if named {
        return Err("name one of --dir and --memory, once".into());
    }
    Ok(Some(store))
}

/// The configuration file at `path`, unless one was `named` already.
fn one_file(named: bool, path: &str) -> Result<Option<PathBuf>, String> {
    if named {
        return Err("name one --config file, once".into());
    }
    Ok(Some(PathBuf::from(path)))
}

/// The setting `NAME=VALUE` names, and its value. The value is a whole
/// number, any other number, or else a word.
fn setting(text: &str) -> Result<(String, Value), String> {
    let (name, given) = text.split_once('=').ok_or_else(|| format!("--set takes NAME=VALUE, not {text}"))?;
    let value = match (given.parse::<i128>(), given.parse::<f64>()) {
        (Ok(n), _) => Value::Exact(Decimal::new(n, 0)),
        (Err(_), Ok(x)) => Value::Approx(x),
        (Err(_), Err(_)) => Value::Char(given.into()),
    };
    Ok((name.trim().to_owned(), value))
}

/// Serves `config` until `stop` is done, hurried once `hurry` is
/// (`Server::serve_until`), then closes the database, if it is kept
/// somewhere. `ready` is given where it listens, once it does, its
/// diagnostics have told `listening` and `stop` has been polled once. It
/// runs on the server's runtime, so it should not wait long. On Unix,
/// SIGHUP opens the log file again from the start. So it does before
/// `ready`, and a SIGHUP sent once `ready` is called cannot end the
/// process. A SIGTERM sent then, heard by `signalled` from its first poll,
/// stops it cleanly.
///
/// # Errors
///
/// What failed, for the operator, in opening or closing the database, or
/// in listening.
pub fn run(
    config: &Config,
    ready: impl FnOnce(&[String]),
    (stop, hurry): (impl Future<Output = ()>, impl Future<Output = ()>),
) -> Result<(), String> {
    let runtime = turborel_server::runtime::runtime(None).map_err(|e| format!("cannot start: {e}"))?;
    let retaken = Retaken::default();
    within(config, Some((&runtime, &retaken)), |mut server| {
        let db = server.database().clone();
        mechanisms(&db)?.into_iter().try_for_each(|m| server.add_authenticator(m)).map_err(|e| e.to_string())?;
        server.set_opener(Arc::new(served::Opening::new(config, runtime.handle().clone(), &retaken)));
        let halted = hosted::halted(&db);
        let stop = async move {
            tokio::select! {
                () = stop => {}
                () = halted => {}
            }
        };
        runtime.block_on(serve(server, ready, (stop, hurry), &retaken))?;
        hosted::why_halted(&db).map_or(Ok(()), Err)
    })
}

/// The mechanisms clients of `db` prove who they are by, each over its own
/// users: `password`, `scram-sha-256`, `scram-sha-256-plus` and
/// `certificate`, and trust of this machine if SERVER.TRUST_LOCAL is ON.
///
/// # Errors
///
/// A mechanism cannot be made.
pub(crate) fn mechanisms(db: &Database) -> Result<Vec<Arc<dyn Authenticator>>, String> {
    let credentials = Pbkdf2::of(db);
    let scram = Scram::new(db.clone(), &credentials).map_err(|e| e.to_string())?;
    let mut mechanisms: Vec<Arc<dyn Authenticator>> = vec![
        Arc::new(Password::new(db.clone(), &credentials).map_err(|e| e.to_string())?),
        Arc::new(scram.plus()),
        Arc::new(scram),
        Arc::new(Certificate::new(db.clone())),
    ];
    if settings::text(db, TRUST_LOCAL) == turborel::settings::ON {
        mechanisms.push(Arc::new(Trust));
    }
    Ok(mechanisms)
}

/// Does `work` with a server of `config`'s database, its settings set as
/// `config` says. Then it closes the database, if it is kept somewhere,
/// whether `work` failed or not. On `hearing`'s runtime, if given, SIGHUP
/// opens the log file again from the start, and takes again the TLS its
/// slot holds and that of its replica's links.
///
/// # Errors
///
/// What failed, for the operator, in opening or closing the database, in
/// setting a setting, or in `work`.
fn within(config: &Config, hearing: Option<(&Runtime, &Retaken)>, work: impl FnOnce(Server) -> Result<(), String>) -> Result<(), String> {
    // Read first, so a file that is wrong touches nothing.
    let entries = config_file::entries(config)?;
    let db = Database::new();
    // Before the database opens, so its opening is told too.
    let sink = match &config.log {
        Some(path) => {
            Lines::appending(path).map_err(|e| format!("cannot open the log {}: {e}", path.display()))?.noting(noted(&db, path, true)?)
        }
        None => Lines::to_stderr().map_err(|e| format!("cannot write the log: {e}"))?,
    };
    if let Some((runtime, retaken)) = hearing {
        hangups(runtime, sink.reopener(), retaken.clone())?;
    }
    db.set_diagnostics(Box::new(sink)).map_err(|e| e.to_string())?;
    let host_keys = register(&db, config)?;
    // The server's settings are declared before any is given, because a
    // replica's are read before the database is opened (RULES.md D57).
    settings::declare(&db).map_err(|e| e.to_string())?;
    turborel_server::databases::declare(&db).map_err(|e| e.to_string())?;
    let given = config_file::given(&db, config, entries)?;
    // Those read as the database is created or opened are set before it is.
    // So are the files a replica presents (RULES.md D57), set again after
    // with the others of their kind, over any value recorded.
    let (early, late): (Vec<_>, Vec<_>) = given.iter().partition(|g| read_as_opened(&db, &g.name));
    let presented: Vec<&config_file::Given> = given.iter().filter(|g| before_open(&g.name) && !read_as_opened(&db, &g.name)).collect();
    let set = |g: &&config_file::Given| g.set(&db);
    // A database kept in memory is created in no directory (RULES.md D36).
    let fixed = early.iter().find(|g| effect_of(&db, &g.name) == Some(Effect::Creation)).filter(|_| config.store == Store::Memory);
    if let Some(g) = fixed {
        return Err(format!(
            "cannot set {}: it is fixed when a database is created in its directory, and --memory keeps it in memory",
            g.name
        ));
    }
    early.iter().try_for_each(set)?;
    hosted::start(&db, config, &host_keys, false)?;
    if replication::replicated(&db) {
        presented.iter().try_for_each(set)?;
    }
    let node = match &config.store {
        Store::Dir(dir) => opened(&db, dir, hearing.map(|(runtime, _)| runtime), config.owner.is_some())?,
        Store::Memory => None,
    };
    if let Some((_, retaken)) = hearing {
        heard(retaken, &db, node.as_ref(), config);
    }
    let outcome = Server::new(db.clone()).map_err(|e| e.to_string()).and_then(|server| {
        settled(config, &db, (node.as_ref(), hearing.map(|(runtime, _)| runtime)), &late)?;
        work(server)
    });
    let stopped = node.as_ref().map_or(Ok(()), |node| node.stop(&db).map_err(|e| format!("cannot stop the replica: {e}")));
    let closed = match &config.store {
        Store::Dir(dir) => db.close().map_err(|e| format!("cannot close {}: {e}", dir.display())),
        Store::Memory => Ok(()),
    };
    outcome.and(stopped).and(closed)
}

/// Registers with `db` the plug-ins the program ships (RULES.md D26, D48,
/// D460). They are the kernels of the widest vector instructions the
/// processor has, and LZ4. They are AES-256-GCM and ChaCha20-Poly1305 with
/// the keys of `--keys`, and SHA-256 and SHA-512. They are the cryptography
/// of packages, and HMAC-SHA-256 if `--checksum-key` names its key. The
/// geometry types and their functions are built in.
pub(crate) fn register(db: &Database, config: &Config) -> Result<hosted::HostKeys, String> {
    db.register_kernels(Box::new(Simd::detect())).map_err(refused("the SIMD kernels"))?;
    db.register_encoding(Box::new(Lz4)).map_err(refused("LZ4"))?;
    let (keyring, host_keys) = hosted::keyring(db, config)?;
    db.register_encoding(Box::new(AesGcm::new(Arc::clone(&keyring)))).map_err(refused("AES-256-GCM"))?;
    db.register_encoding(Box::new(ChaCha20Poly1305::new(Arc::clone(&keyring)))).map_err(refused("ChaCha20-Poly1305"))?;
    db.register_hash_function(Box::new(Sha256)).map_err(refused("SHA-256"))?;
    db.register_hash_function(Box::new(Sha512)).map_err(refused("SHA-512"))?;
    db.set_package_crypto(Arc::new(turborel_server::packages::Crypto)).map_err(refused("the cryptography of packages"))?;
    if let Some(name) = &config.checksum_key {
        let keyed = HmacSha256::new(Arc::clone(&keyring), name).map_err(refused("HMAC-SHA-256"))?;
        db.register_hash_function(Box::new(keyed)).map_err(refused("HMAC-SHA-256"))?;
    }
    Ok(host_keys)
}

/// What says a plug-in, `what`, could not be registered.
fn refused(what: &'static str) -> impl Fn(turborel::error::SqlError) -> String {
    move |e| format!("cannot register {what}: {e}")
}

/// When a change of the setting `name` of `db` takes effect, if it is one.
fn effect_of(db: &Database, name: &str) -> Option<Effect> {
    let settings = db.settings().unwrap_or_default();
    settings.iter().find(|l| l.definition.name.eq_ignore_ascii_case(name.trim())).map(|l| l.definition.effect)
}

/// Has SIGHUP take again what the default database `db` adds, its node's
/// TLS, as the server's (RULES.md D1627), and on Unix its hold, from
/// `config`'s `--config` but for what `--set` gave (RULES.md D2488).
#[cfg_attr(not(unix), expect(unused_variables, reason = "off Unix no SIGHUP takes a hold again"))]
fn heard(retaken: &Retaken, db: &Database, node: Option<&replication::Replication>, config: &Config) {
    if let Some(node) = node {
        retaken.members.lock().unwrap_or_else(PoisonError::into_inner).insert(String::new(), Arc::clone(node.transport()));
    }
    #[cfg(unix)]
    retaken.hold(String::new(), held::Held::new(db.clone(), config.file.clone(), &config.settings));
}

/// Whether a replica sets the setting `name` before it opens as well as
/// after, as it is read before (`replication::read_before_open`) or holds
/// the replica's clients off while it serves as a backup (RULES.md D2486).
pub(crate) fn before_open(name: &str) -> bool {
    replication::read_before_open(name) || turborel::settings::is_hold(name)
}

/// Whether the setting `name` of `db` is read as a database is created or
/// opened, and so set before it is.
pub(crate) fn read_as_opened(db: &Database, name: &str) -> bool {
    let settings = db.settings().unwrap_or_default();
    settings
        .iter()
        .find(|l| l.definition.name.eq_ignore_ascii_case(name.trim()))
        .is_some_and(|l| turborel::settings::read_as_opened(&l.definition))
}

/// Serves `server` where its settings say, until `stop`, hurried at
/// `hurry`. `ready` is told where it listens. Its TLS, if any, and its
/// databases are put in `retaken`, for SIGHUP to take again, and its
/// databases are taken out once it stops (RULES.md D2766).
async fn serve(
    server: Server,
    ready: impl FnOnce(&[String]),
    (stop, hurry): (impl Future<Output = ()>, impl Future<Output = ()>),
    retaken: &Retaken,
) -> Result<(), String> {
    let native: Arc<dyn Protocol> = Arc::new(Native);
    let endpoints = listening::bind(server.database(), &native).await.map_err(|e| e.to_string())?;
    *retaken.tls.lock().unwrap_or_else(PoisonError::into_inner) = endpoints.iter().find_map(|e| e.tls.clone());
    *retaken.databases.lock().unwrap_or_else(PoisonError::into_inner) = Some(server.databases());
    server.databases().follow_memory(memory::container()).map_err(|e| e.to_string())?;
    let names: Vec<String> = endpoints.iter().map(|e| e.listener.address()).collect();
    // Ready as `stop` is first polled, once the server takes connections
    // and has told `listening`. So that line goes to the log a rotation
    // signalled at once moves away. SIGHUP is heard already (`within`).
    // `stop` is polled once before, and it hears what stops the server from
    // its first poll (`signalled`). So a SIGTERM sent as soon as the
    // program is ready stops it cleanly, neither ending the process nor
    // lost.
    let stop = async move {
        let mut stop = std::pin::pin!(stop);
        let stopped = std::future::poll_fn(|cx| Poll::Ready(stop.as_mut().poll(cx).is_ready())).await;
        ready(&names);
        if !stopped {
            stop.await;
        }
    };
    server.serve_until(endpoints, stop, hurry).await;
    // The server's databases hold its opener, which holds `retaken`. Kept
    // there, they would hold themselves, and the database and its log's
    // sink would never go, nor its last lines be written as `run` returns
    // (RULES.md D2766).
    drop(retaken.databases.lock().unwrap_or_else(PoisonError::into_inner).take());
    Ok(())
}

mod backup;
pub mod config_file;
// SIGHUP takes the hold again, and off Unix there is none (RULES.md D2488).
#[cfg(any(unix, test))]
mod held;
mod hosted;
mod memory;
mod opening;
mod password_file;
mod rekey;
mod reseal;
mod served;
mod signals;
mod users;

pub use self::backup::{BackupCommand, instant, parse_backup, run_backup};
use hosted::noted;
use opening::{opened, settled};
pub use rekey::run_rekey;
pub use reseal::{parse_reseal, run_reseal};
pub use signals::signalled;
use signals::{Retaken, hangups};
pub use users::{Owner, UserCommand, parse_user, read_owner_password, run_user};

// Unit tests of the command line read (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
