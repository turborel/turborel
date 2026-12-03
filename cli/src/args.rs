//! \[DESIGN\] The command line of `turborel` (RULES.md D46). It names
//! where the server is, who connects, the SQL to run, and the files to
//! import (D59).

use std::path::PathBuf;
use std::time::Duration;

use turborel_client::connection::Password;
use turborel_client::import::{DEFAULT_BATCH, Dialect, Import};
use turborel_client::settings::{LeastVersion, TlsOffer, groups};
use turborel_client::timeouts::Timeouts;

mod output;
pub use output::{Environment, Settings};

/// The host connected to, unless one is named. It is the client's own
/// default, the loopback by name.
pub const DEFAULT_HOST: &str = turborel_client::settings::DEFAULT_HOST;
/// The port connected to, unless one is named. It is the client's, the
/// server's own default.
pub use turborel_client::settings::DEFAULT_PORT;
/// The environment variable a password may be given in.
pub const PASSWORD_VARIABLE: &str = "TURBOREL_PASSWORD";
/// \[EXTENSION\] The environment variable that may name the database, of
/// those the server serves (RULES.md D1550).
pub const DATABASE_VARIABLE: &str = "TURBOREL_DATABASE";
/// \[EXTENSION\] The environment variable that may name the role the
/// session sets as it signs in (RULES.md D2605).
pub const ROLE_VARIABLE: &str = "TURBOREL_ROLE";

/// The word that begins the administrative commands (RULES.md D218).
const ADMIN: &str = "admin";

/// Where the server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Server {
    /// At a host's port, over TCP, or over TLS if `tls` says how.
    Tcp {
        /// The host's name or address.
        host: String,
        /// The port.
        port: u16,
        /// TLS, if the connection is secured.
        tls: Option<Tls>,
    },
    /// At a Unix socket, or on Windows a named pipe.
    #[cfg(any(unix, windows))]
    Socket(PathBuf),
}

/// How a connection is secured by TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tls {
    /// The PEM file of the certificate authorities trusted, if one is
    /// named.
    pub roots: Option<PathBuf>,
    /// Whether the platform's certificate authorities are trusted too.
    /// They are only when asked (`--tls-system-roots`).
    pub system: bool,
    /// The name the server's certificate is checked against. It is the
    /// host's, unless one is named.
    pub name: Option<String>,
    /// The PEM files of the certificate chain the client presents and of
    /// its private key, if it presents one.
    pub identity: Option<(PathBuf, PathBuf)>,
    /// The least version of TLS taken and the key exchange groups offered
    /// (`--tls-least-version`, `--tls-key-exchange`, RULES.md D2758).
    pub offer: TlsOffer,
}

/// How the user proves who they are.
#[derive(Debug, Clone)]
pub enum Credentials {
    /// By nothing, trusted as a server trusts a client of its machine.
    Trust,
    /// By a password, typed at the terminal, proved by SCRAM-SHA-256.
    Ask,
    /// By this password, from the environment, proved by SCRAM-SHA-256.
    Given(Password),
    /// By the certificate presented over TLS (`Tls::identity`).
    Certificate,
}

/// SQL to run, in the order named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Statements given on the command line.
    Command(String),
    /// Statements in a file.
    File(PathBuf),
    /// Statements read from standard input, typed if it is a terminal.
    Standard,
    /// Rows of a file, imported as `Options::import` says (RULES.md D59).
    Import(PathBuf),
}

/// How the files `--import` names are read, and where their rows go
/// (RULES.md D59).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Importing {
    /// The table, the batches, whether bad rows are skipped.
    pub into: Import,
    /// How the files are written.
    pub dialect: Dialect,
    /// \[DESIGN\] How many connections import each file at once, each a
    /// contiguous range of it (RULES.md D1148). It is 1 by default.
    pub jobs: usize,
}

/// CSV, a format `--format` names, and the default.
const CSV: &str = "csv";
/// Tab-separated text.
const TSV: &str = "tsv";

/// What a session is to do.
#[derive(Debug, Clone)]
pub struct Options {
    /// Where the server is.
    pub server: Server,
    /// Who connects.
    pub user: String,
    /// \[EXTENSION\] The database, of those the server serves, its sessions
    /// are of; none for its default (RULES.md D1550).
    pub database: Option<String>,
    /// \[EXTENSION\] The role its sessions set as they sign in, as SET ROLE
    /// of it would; none for none (RULES.md D2605).
    pub role: Option<String>,
    /// How they prove it.
    pub credentials: Credentials,
    /// What to run.
    pub inputs: Vec<Input>,
    /// Whether the first statement that fails ends a run not typed.
    pub stop_on_error: bool,
    /// What a null value is shown as, and what a field imported is
    /// written as to be null.
    pub null: String,
    /// How long it waits on the server, to connect and log in, and for
    /// each reply after.
    pub timeouts: Timeouts,
    /// How files are imported, if any are.
    pub import: Option<Importing>,
    /// How results are written, the variables set, and what the
    /// environment names (RULES.md D212, D213).
    pub settings: Settings,
}

/// What the command line asks for.
#[derive(Debug, Clone)]
pub enum Command {
    /// The usage text.
    Help,
    /// The release, as `turborel::product` gives it.
    Version,
    /// A session.
    Run(Box<Options>),
    /// \[EXTENSION\] A command of the package manager, `turborel extension
    /// ...` (RULES.md D171, D260).
    Extension(Box<crate::extension::Invocation>),
    /// The usage text of `turborel extension`.
    ExtensionHelp,
    /// \[DESIGN\] An administrative command, `turborel admin ...`, and the
    /// session it runs in (RULES.md D218).
    Admin(Box<crate::admin::Invocation>),
    /// The usage text of `turborel admin`.
    AdminHelp,
}

/// What the command line asks for in place of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Help,
    Version,
}

/// What the command line named, before it is checked.
#[derive(Debug, Default)]
struct Named {
    /// The help or the release, if asked for instead of a session.
    asked: Option<Asked>,
    host: Option<String>,
    port: Option<u16>,
    socket: Option<PathBuf>,
    user: Option<String>,
    database: Option<String>,
    role: Option<String>,
    ask: bool,
    roots: Option<PathBuf>,
    system: bool,
    name: Option<String>,
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
    offer: Option<TlsOffer>,
    inputs: Vec<Input>,
    stop_on_error: bool,
    output: NamedOutput,
    timeouts: Timeouts,
    import: NamedImport,
    settings: Settings,
}

/// What the command line named of how results are shown.
#[derive(Debug, Default)]
struct NamedOutput {
    null: Option<String>,
}

/// What the command line named of an import, before it is checked.
#[derive(Debug, Default)]
struct NamedImport {
    table: Option<String>,
    format: Option<String>,
    header: bool,
    delimiter: Option<String>,
    batch: Option<u64>,
    skip: bool,
    jobs: Option<usize>,
}

/// What the command line `args`, without the program's name, asks for.
/// `env` gives the environment's variables.
///
/// # Errors
///
/// What is wrong with it, for the user.
pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Command, String> {
    let Some((first, after)) = args.split_first() else { return run(&[], env) };
    if first == "extension" {
        return Ok(crate::extension::parse(after, env)?.map_or(Command::ExtensionHelp, |inv| Command::Extension(Box::new(inv))));
    }
    if first == ADMIN {
        let (named, words) = named(after, true)?;
        if named.asked.is_some() || words.is_empty() {
            return Ok(Command::AdminHelp);
        }
        let options = options(named, env)?;
        return Ok(Command::Admin(Box::new(crate::admin::Invocation::new(options, &words)?)));
    }
    run(args, env)
}

/// The session the command line `args` asks for, or its help or release.
fn run(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Command, String> {
    let (named, _) = named(args, false)?;
    match named.asked {
        Some(Asked::Help) => return Ok(Command::Help),
        Some(Asked::Version) => return Ok(Command::Version),
        None => {}
    }
    options(named, env).map(|o| Command::Run(Box::new(o)))
}

/// What `args` name, and, if `words` are taken, the words after the
/// first that is no option, as an administrative command's.
fn named(args: &[String], words: bool) -> Result<(Named, Vec<String>), String> {
    let mut named = Named::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
        if output::option(arg, &mut value, &mut named.settings)? {
            continue;
        }
        match arg.as_str() {
            "--help" => named.asked = Some(Asked::Help),
            "--version" => named.asked = Some(Asked::Version),
            "-h" | "--host" => named.host = Some(value()?),
            "-p" | "--port" => named.port = Some(port(&value()?)?),
            "--socket" => named.socket = Some(PathBuf::from(value()?)),
            "-U" | "--user" => named.user = Some(value()?),
            "-d" | "--database" => named.database = Some(value()?),
            "--role" => named.role = Some(value()?),
            "-W" | "--password" => named.ask = true,
            "--tls" => named.roots = Some(PathBuf::from(value()?)),
            "--tls-system-roots" => named.system = true,
            "--server-name" => named.name = Some(value()?),
            "--certificate" => named.certificate = Some(PathBuf::from(value()?)),
            "--key" => named.key = Some(PathBuf::from(value()?)),
            "--tls-least-version" => named.offer.get_or_insert_default().least_version = least_version(&value()?)?,
            "--tls-key-exchange" => named.offer.get_or_insert_default().key_exchange = groups(&value()?)?,
            "-c" | "--command" => named.inputs.push(Input::Command(value()?)),
            "-f" | "--file" => named.inputs.push(Input::File(PathBuf::from(value()?))),
            "--stop-on-error" => named.stop_on_error = true,
            "--null" => named.output.null = Some(value()?),
            "--connect-timeout" => named.timeouts.connect = seconds(&value()?)?,
            "--read-timeout" => named.timeouts.read = seconds(&value()?)?,
            "--import" => named.inputs.push(Input::Import(PathBuf::from(value()?))),
            "--table" => named.import.table = Some(value()?),
            "--format" => named.import.format = Some(value()?),
            "--header" => named.import.header = true,
            "--delimiter" => named.import.delimiter = Some(value()?),
            "--batch" => named.import.batch = Some(rows(&value()?)?),
            "--skip-bad-rows" => named.import.skip = true,
            "--jobs" => named.import.jobs = Some(jobs(&value()?)?),
            other => {
                if words && !other.starts_with('-') {
                    let all = std::iter::once(arg).chain(rest).cloned().collect();
                    return Ok((named, all));
                }
                return Err(format!("{other} is not an option\n\n{}", crate::USAGE));
            }
        }
    }
    Ok((named, Vec::new()))
}

/// The port `text` names.
fn port(text: &str) -> Result<u16, String> {
    text.parse().map_err(|_| format!("{text} is no port"))
}

/// The least version of TLS `text` names, 1.2 or 1.3.
fn least_version(text: &str) -> Result<LeastVersion, String> {
    LeastVersion::parse(text).ok_or_else(|| format!("{text} is no version of TLS: 1.2 or 1.3"))
}

/// The limit of time `text` names, in whole seconds, none for 0.
fn seconds(text: &str) -> Result<Option<Duration>, String> {
    let n: u64 = text.parse().map_err(|_| format!("{text} is no number of seconds"))?;
    Ok((n > 0).then(|| Duration::from_secs(n)))
}

/// The number of rows `text` names.
fn rows(text: &str) -> Result<u64, String> {
    text.parse().map_err(|_| format!("{text} is no number of rows"))
}

/// The number of jobs `text` names, 1 or more.
fn jobs(text: &str) -> Result<usize, String> {
    text.parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("{text} is no number of jobs: 1 or more"))
}

/// How the files `inputs` names are imported, if it names any, as
/// `named` says, null written `null`. An import's options are taken only
/// with one, and its table always.
fn importing(inputs: &[Input], named: &NamedImport, null: &str) -> Result<Option<Importing>, String> {
    if !inputs.iter().any(|i| matches!(i, Input::Import(_))) {
        let any = named.table.is_some() || named.format.is_some() || named.delimiter.is_some() || named.batch.is_some();
        if any || named.header || named.skip || named.jobs.is_some() {
            return Err("--table, --format, --header, --delimiter, --batch, --skip-bad-rows and --jobs are of an import: \
                        name --import FILE too"
                .into());
        }
        return Ok(None);
    }
    let Some(table) = &named.table else { return Err("--import needs the table its rows go into: --table NAME".into()) };
    let format = named.format.as_deref().unwrap_or(CSV);
    let mut dialect = if format.eq_ignore_ascii_case(CSV) {
        Dialect::csv()
    } else if format.eq_ignore_ascii_case(TSV) {
        Dialect::tsv()
    } else {
        return Err(format!("{format} is no format: {CSV} or {TSV}"));
    };
    if let Some(text) = &named.delimiter {
        let mut chars = text.chars();
        let (Some(one), None) = (chars.next(), chars.next()) else { return Err(format!("--delimiter is one character, not {text:?}")) };
        dialect = dialect.with_delimiter(one)?;
    }
    if named.header {
        dialect = dialect.with_header();
    }
    let into = Import { batch: named.batch.unwrap_or(DEFAULT_BATCH), skip: named.skip, ..Import::into(table) };
    Ok(Some(Importing { into, dialect: dialect.with_null(null), jobs: named.jobs.unwrap_or(1) }))
}

/// The options `named` makes, checked.
fn options(named: Named, env: &dyn Fn(&str) -> Option<String>) -> Result<Options, String> {
    let null = named.output.null.clone().unwrap_or_default();
    let import = importing(&named.inputs, &named.import, &null)?;
    let user = named.user.or_else(|| env("USER")).or_else(|| env("USERNAME")).ok_or_else(|| "name the user: --user NAME".to_owned())?;
    let identity = match (named.certificate, named.key) {
        (Some(certificate), Some(key)) => Some((certificate, key)),
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => return Err("--certificate and --key name a certificate and its key: both".into()),
    };
    let credentials = match (named.ask, env(PASSWORD_VARIABLE), identity.is_some()) {
        (true, _, _) => Credentials::Ask,
        (false, Some(password), _) => Credentials::Given(Password(password)),
        (false, None, true) => Credentials::Certificate,
        (false, None, false) => Credentials::Trust,
    };
    let secured = named.roots.is_some() || named.system;
    if (named.name.is_some() || identity.is_some() || named.offer.is_some()) && !secured {
        return Err("--server-name, --certificate, --key, --tls-least-version and --tls-key-exchange are of TLS: name --tls or \
                    --tls-system-roots too"
            .into());
    }
    let offer = named.offer.unwrap_or_default();
    let tls = secured.then_some(Tls { roots: named.roots, system: named.system, name: named.name, identity, offer });
    let server = server(named.socket, named.host, named.port, tls)?;
    let inputs = if named.inputs.is_empty() { vec![Input::Standard] } else { named.inputs };
    let (stop_on_error, timeouts) = (named.stop_on_error, named.timeouts);
    let mut settings = named.settings;
    settings.environment = Environment::of(env);
    settings.layout.null.clone_from(&null);
    let database = named.database.or_else(|| env(DATABASE_VARIABLE)).filter(|name| !name.is_empty());
    let role = named.role.or_else(|| env(ROLE_VARIABLE)).filter(|name| !name.is_empty());
    Ok(Options { server, user, database, role, credentials, inputs, stop_on_error, null, timeouts, import, settings })
}

/// Where the server is. It is at the Unix socket or named pipe `socket`,
/// if one is named, and nothing else of where. Else it is at `host`'s
/// `port`, over `tls` if given.
fn server(socket: Option<PathBuf>, host: Option<String>, port: Option<u16>, tls: Option<Tls>) -> Result<Server, String> {
    let Some(path) = socket else {
        return Ok(Server::Tcp { host: host.unwrap_or_else(|| DEFAULT_HOST.to_owned()), port: port.unwrap_or(DEFAULT_PORT), tls });
    };
    if host.is_some() || port.is_some() || tls.is_some() {
        return Err("--socket names where the server is: not with --host, --port or TLS".into());
    }
    socket_server(path)
}

/// The server at the Unix socket `path`, on Unix. At the named pipe
/// `path`, on Windows.
#[cfg(any(unix, windows))]
#[expect(clippy::unnecessary_wraps, reason = "elsewhere than Unix and Windows, it fails")]
pub(crate) fn socket_server(path: PathBuf) -> Result<Server, String> {
    Ok(Server::Socket(path))
}

/// None elsewhere than Unix and Windows, as neither Unix sockets nor named
/// pipes are there.
#[cfg(not(any(unix, windows)))]
pub(crate) fn socket_server(_: PathBuf) -> Result<Server, String> {
    Err("--socket: a Unix socket is reached on Unix only, a named pipe on Windows only".into())
}
