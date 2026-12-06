//! \[DESIGN\] Connection settings from outside the program (RULES.md D202,
//! D203). They say where the servers are, as whom to connect, how, and
//! what a server must be. They are read from layers of `Options`. The
//! layers are the program's own (or a connection URI's), then a service's
//! section of the service file, then the environment, then the defaults.
//! Each setting is taken from the first layer that has it. A password none
//! of them gives is looked up in the
//! password file. `Settings::connect` connects as they say (`failover.rs`).

mod files;
mod options;
mod uri;
mod values;

use std::path::{Path, PathBuf};
use std::time::Duration;

use turborel::error::{Code, SqlError, SqlState};
use turborel_protocol::Failure;

pub use options::{
    APPLICATION_NAME, CHANNEL_BINDING, CONNECT_TIMEOUT, DATABASE, ENVIRONMENT, HOST, KEYS, LOAD_BALANCE, Options, PASSFILE, PASSWORD, PORT,
    RANGE, ROLE, SERVER_NAME, SERVICE, SERVICE_FILE, TARGET, TLS_CERTIFICATE, TLS_KEY, TLS_KEY_EXCHANGE, TLS_LEAST_VERSION, TLS_MODE,
    TLS_ROOTS, TLS_SYSTEM_ROOTS, USER,
};
pub use turborel_protocol::tls::{DEFAULT_GROUPS, Group, LeastVersion, group_list, groups};
pub use uri::SCHEME;
pub use values::{ChannelBinding, LoadBalance, TargetRole, TlsMode};

use crate::connection::Result;
use crate::timeouts::CONNECT_WITHIN;

/// \[DESIGN\] The port of the native protocol (RULES.md D42), where a
/// server listens unless told otherwise.
pub const DEFAULT_PORT: u16 = 7422;
/// \[DESIGN\] The host connected to when none is named.
pub const DEFAULT_HOST: &str = "localhost";
/// \[DESIGN\] The service file read when none is named, in the home
/// directory.
pub const DEFAULT_SERVICE_FILE: &str = ".turborel_service.conf";
/// \[DESIGN\] The password file read when none is named, in the home
/// directory.
pub const DEFAULT_PASSFILE: &str = ".turborel_pass";
/// What separates the hosts of a list, and their ports.
const LIST: char = ',';

/// A setting that cannot be read, or settings no connection can be made
/// by. It is SQLSTATE 08001, the client unable to connect.
pub(crate) fn invalid(msg: &str) -> Failure {
    Failure::from(&SqlError::new(Code::Connection, msg).with_state(SqlState::UNABLE_TO_CONNECT))
}

/// Where a server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// At this host name or address, and port, over TCP.
    Tcp(String, u16),
    /// At the Unix socket of this path; on Windows, the named pipe.
    Local(PathBuf),
}

/// The files a connection's TLS is made of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsFiles {
    /// A PEM file of the authorities trusted.
    pub roots: Option<PathBuf>,
    /// Whether the platform's authorities are trusted too.
    pub system_roots: bool,
    /// A PEM file of the client's certificate chain, to present.
    pub certificate: Option<PathBuf>,
    /// A PEM file of its private key.
    pub key: Option<PathBuf>,
    /// The name the server's certificate is checked against, if not the
    /// host's.
    pub server_name: Option<String>,
    /// \[EXTENSION\] The client's certificate chain and key held in memory,
    /// presented in place of `certificate` and `key` (RULES.md D2560). No
    /// connection setting names them, as they are never text.
    #[cfg(feature = "tls")]
    pub credentials: Option<crate::tls::identity::Credentials>,
    /// The versions of TLS and the key exchange groups offered.
    pub offer: TlsOffer,
}

/// What a connection's TLS offers the server (RULES.md D2758).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsOffer {
    /// The least version taken, TLS 1.3 unless told.
    pub least_version: LeastVersion,
    /// The key exchange groups offered, in the client's order of
    /// preference, its key shared for the first.
    pub key_exchange: Vec<Group>,
}

/// TLS 1.3 alone, by rustls's groups, the hybrid of X25519 and ML-KEM-768
/// first.
impl Default for TlsOffer {
    fn default() -> TlsOffer {
        TlsOffer { least_version: LeastVersion::default(), key_exchange: DEFAULT_GROUPS.to_vec() }
    }
}

/// The least version of TLS `text` names, the value of `key`.
fn least_version(key: &str, text: &str) -> Result<LeastVersion> {
    LeastVersion::parse(text)
        .ok_or_else(|| invalid(&format!("[DESIGN] {key} is {text}, not one of {}", turborel_protocol::tls::LEAST_VERSIONS.join(", "))))
}

/// The key exchange groups `text` names, by commas, the value of `key`.
fn key_exchange(key: &str, text: &str) -> Result<Vec<Group>> {
    groups(text).map_err(|e| invalid(&format!("[DESIGN] {key}: {e}")))
}

impl TlsFiles {
    /// Whether the client presents a certificate, held in memory or named
    /// by a file.
    pub fn presents(&self) -> bool {
        #[cfg(feature = "tls")]
        if self.credentials.is_some() {
            return true;
        }
        self.certificate.is_some()
    }
}

/// How to connect, as the settings say.
#[derive(Clone)]
pub struct Settings {
    /// The servers, tried in turn.
    pub hosts: Vec<Host>,
    /// The user to connect as.
    pub user: String,
    /// The user's password, if given, else the password file's.
    pub password: Option<String>,
    /// How TLS is used, `verify-full` unless the settings choose a weaker
    /// mode (RULES.md D3210).
    pub tls_mode: TlsMode,
    /// Whether SCRAM binds its channel, if the settings say. None takes
    /// the default of `binding_for` (RULES.md D3212).
    pub channel_binding: Option<ChannelBinding>,
    /// The program's name, as it tells the server.
    pub application_name: Option<String>,
    /// How long each step of connecting waits. None is no limit.
    pub connect_timeout: Option<Duration>,
    /// The password file, if any.
    pub passfile: Option<PathBuf>,
    /// What a server must be.
    pub target: TargetRole,
    /// Whether the servers are tried in order.
    pub load_balance: LoadBalance,
    /// The files TLS is made of.
    pub tls: TlsFiles,
    /// \[EXTENSION\] The database the session is of, among those the
    /// server serves, as its Hello names it; none for the server's default
    /// (RULES.md D1550).
    pub database: Option<String>,
    /// \[EXTENSION\] The role the session sets as it signs in, as its
    /// Hello names it; none for none (RULES.md D2605).
    pub role: Option<String>,
    /// \[EXTENSION\] The range of a cluster the session is of, as its Hello
    /// names it; none for none (RULES.md D3610).
    pub range: Option<u64>,
    /// The SCRAM keys of its connections, so a reconnection skips their
    /// derivation. Its clones share it.
    #[cfg(feature = "scram")]
    pub key_cache: crate::scram::KeyCache,
}

impl std::fmt::Debug for Settings {
    /// Never the password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("hosts", &self.hosts)
            .field("user", &self.user)
            .field("tls_mode", &self.tls_mode)
            .field("database", &self.database)
            .field("role", &self.role)
            .field("range", &self.range)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// The value of `key` in `options` parsed by `parse`, or `default`.
fn read<T>(options: &Options, key: &str, parse: impl Fn(&str, &str) -> Result<T>, default: T) -> Result<T> {
    options.get(key).map_or(Ok(default), |text| parse(key, text))
}

/// A path setting's value.
fn path(options: &Options, key: &str) -> Option<PathBuf> {
    options.get(key).map(PathBuf::from)
}

/// The port `text` is, the value of `key`.
fn port(key: &str, text: &str) -> Result<u16> {
    text.trim().parse().map_err(|_| invalid(&format!("[DESIGN] {key} is {text}, no port")))
}

/// The hosts `hosts` names, each of its own port, or the port of the
/// same place in `ports`, or the one port `ports` gives, or the default.
fn hosts(hosts: &str, ports: &str) -> Result<Vec<Host>> {
    let ports: Vec<u16> = ports.split(LIST).filter(|p| !p.trim().is_empty()).map(|p| port(PORT, p)).collect::<Result<_>>()?;
    let names: Vec<&str> = hosts.split(LIST).map(str::trim).collect();
    let fallback = |i: usize| ports.get(i).or_else(|| ports.first().filter(|_| ports.len() == 1)).copied().unwrap_or(DEFAULT_PORT);
    names.iter().enumerate().map(|(i, name)| host(name, fallback(i))).collect()
}

/// The host `name` is. A path is a local socket's. `[<address>]` or
/// `[<address>]:<port>` is IPv6. Else it is `<name>:<port>`, or a name at
/// `default`.
fn host(name: &str, default: u16) -> Result<Host> {
    if name.is_empty() {
        return Err(invalid("[DESIGN] a host of the list is empty"));
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return Ok(Host::Local(PathBuf::from(name)));
    }
    if let Some(v6) = name.strip_prefix('[') {
        let (address, after) = v6.split_once(']').ok_or_else(|| invalid(&format!("[DESIGN] {name} has no ]")))?;
        let at = after.strip_prefix(':').map_or(Ok(default), |p| port(HOST, p))?;
        return Ok(Host::Tcp(address.to_owned(), at));
    }
    // A name of two colons or more is an IPv6 address unbracketed, of no
    // port.
    if let Some((h, p)) = name.split_once(':').filter(|(_, p)| !p.contains(':')) {
        return Ok(Host::Tcp(h.to_owned(), port(HOST, p)?));
    }
    Ok(Host::Tcp(name.to_owned(), default))
}

/// The time `text` is, in whole seconds, and 0 for no limit.
fn seconds(key: &str, text: &str) -> Result<Option<Duration>> {
    let n: u64 = text.trim().parse().map_err(|_| invalid(&format!("[DESIGN] {key} is {text}, not a whole number of seconds")))?;
    Ok((n > 0).then(|| Duration::from_secs(n)))
}

/// \[EXTENSION\] The range `text` names, the value of `key`: a whole number
/// from 1 (RULES.md D3610).
fn range(key: &str, text: &str) -> Result<u64> {
    text.trim().parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| invalid(&format!("[EXTENSION] {key} is {text}, not a range")))
}

/// The file `name` in the home directory, if there is one.
fn at_home(name: &str) -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(name))
}

impl Settings {
    /// The settings `explicit` gives, then the service it or the process's
    /// environment names, then the environment, then the defaults.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08001 if a setting cannot be read, a service named cannot
    /// be read, or no user is named.
    pub fn resolve(explicit: &Options) -> Result<Settings> {
        Settings::resolve_in(explicit, |name| std::env::var(name).ok())
    }

    /// The settings of the connection URI `uri`, as `resolve` lays them.
    ///
    /// # Errors
    ///
    /// As `Options::from_uri`'s and `resolve`'s.
    pub fn from_uri(uri: &str) -> Result<Settings> {
        Settings::resolve(&Options::from_uri(uri)?)
    }

    /// The settings as `resolve` lays them, `variable` reading the
    /// environment's variables.
    ///
    /// ```
    /// use turborel_client::settings::{DEFAULT_PORT, Host, Options, Settings, TargetRole};
    ///
    /// let options = Options::from_uri("turborel://ann@db1:7000,db2/?target=read-write")?;
    /// let settings = Settings::resolve_in(&options, |name| (name == "TURBOREL_PORT").then(|| "7500".to_owned()))?;
    /// assert_eq!(settings.hosts, [Host::Tcp("db1".into(), 7000), Host::Tcp("db2".into(), 7500)]);
    /// assert_eq!((settings.user.as_str(), settings.target), ("ann", TargetRole::ReadWrite));
    /// # assert_ne!(DEFAULT_PORT, 7500);
    /// # Ok::<(), turborel_client::Failure>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As `resolve`'s.
    pub fn resolve_in(explicit: &Options, variable: impl Fn(&str) -> Option<String>) -> Result<Settings> {
        let environment = Options::environment(variable);
        let named = explicit.over(&environment);
        let service = match named.get(SERVICE) {
            Some(name) => service(&path(&named, SERVICE_FILE).or_else(|| at_home(DEFAULT_SERVICE_FILE)).unwrap_or_default(), name)?,
            None => Options::new(),
        };
        Settings::of(&explicit.over(&service).over(&environment))
    }

    /// The settings `options` give, laid already, the defaults for the
    /// rest.
    fn of(options: &Options) -> Result<Settings> {
        let user = options.get(USER).ok_or_else(|| invalid("[DESIGN] no user is named: by the program, a service, or TURBOREL_USER"))?;
        Ok(Settings {
            hosts: hosts(options.get(HOST).unwrap_or(DEFAULT_HOST), options.get(PORT).unwrap_or_default())?,
            user: user.to_owned(),
            password: options.get(PASSWORD).map(str::to_owned),
            tls_mode: read(options, TLS_MODE, TlsMode::parse, TlsMode::default())?,
            channel_binding: options.get(CHANNEL_BINDING).map(|text| ChannelBinding::parse(CHANNEL_BINDING, text)).transpose()?,
            application_name: options.get(APPLICATION_NAME).map(str::to_owned),
            connect_timeout: read(options, CONNECT_TIMEOUT, seconds, Some(CONNECT_WITHIN))?,
            passfile: path(options, PASSFILE).or_else(|| at_home(DEFAULT_PASSFILE)),
            target: read(options, TARGET, TargetRole::parse, TargetRole::default())?,
            load_balance: read(options, LOAD_BALANCE, LoadBalance::parse, LoadBalance::default())?,
            tls: TlsFiles {
                roots: path(options, TLS_ROOTS),
                system_roots: read(options, TLS_SYSTEM_ROOTS, values::boolean, false)?,
                certificate: path(options, TLS_CERTIFICATE),
                key: path(options, TLS_KEY),
                server_name: options.get(SERVER_NAME).map(str::to_owned),
                #[cfg(feature = "tls")]
                credentials: None,
                offer: TlsOffer {
                    least_version: read(options, TLS_LEAST_VERSION, least_version, LeastVersion::default())?,
                    key_exchange: read(options, TLS_KEY_EXCHANGE, key_exchange, TlsOffer::default().key_exchange)?,
                },
            },
            database: options.get(DATABASE).map(str::to_owned),
            role: options.get(ROLE).map(str::to_owned),
            range: options.get(RANGE).map(|text| range(RANGE, text)).transpose()?,
            #[cfg(feature = "scram")]
            key_cache: crate::scram::KeyCache::new(),
        })
    }

    /// \[DESIGN\] The channel binding of a connection whose mechanism binds
    /// one if `binds`, over TLS if `over_tls` (RULES.md D3212). It is the
    /// one the settings name. Else it is `require` where a mechanism that
    /// binds runs over TLS whose certificate the mode verifies, as nothing
    /// in the middle can then hold the server's certificate, so a binding
    /// refused there is a server in the middle refused. Elsewhere it is
    /// `prefer`, as a weaker mode was chosen knowingly, a proxy ending TLS
    /// often the reason.
    ///
    /// ```
    /// use turborel_client::settings::{ChannelBinding, Options, Settings};
    ///
    /// let verified = Settings::resolve_in(&Options::from_uri("turborel://ann@db")?, |_| None)?;
    /// assert_eq!(verified.binding_for((true, true)), ChannelBinding::Require);
    /// assert_eq!(verified.binding_for((false, true)), ChannelBinding::Prefer, "a mechanism that binds nothing");
    /// let unverified = Settings::resolve_in(&Options::from_uri("turborel://ann@db/?tls_mode=require")?, |_| None)?;
    /// assert_eq!(unverified.binding_for((true, true)), ChannelBinding::Prefer);
    /// # Ok::<(), turborel_client::Failure>(())
    /// ```
    pub fn binding_for(&self, (binds, over_tls): (bool, bool)) -> ChannelBinding {
        if let Some(named) = self.channel_binding {
            return named;
        }
        if binds && over_tls && self.tls_mode.verifies() { ChannelBinding::Require } else { ChannelBinding::Prefer }
    }

    /// The password to prove at `host`. It is the settings', else the password
    /// file's for `host`, its port and the user, if the file can be read.
    pub fn password_for(&self, host: &Host) -> Option<String> {
        if let Some(password) = &self.password {
            return Some(password.clone());
        }
        let text = files::read_regular(self.passfile.as_deref()?)?;
        let (name, port) = match host {
            Host::Tcp(name, port) => (name.clone(), port.to_string()),
            Host::Local(path) => (path.display().to_string(), DEFAULT_PORT.to_string()),
        };
        files::password(&text, (&name, &port, &self.user))
    }
}

/// The settings of the section `name` of the service file `file`.
///
/// # Errors
///
/// SQLSTATE 08001 if it cannot be read, a line is malformed, or it has no
/// section `name`.
pub fn service(file: &Path, name: &str) -> Result<Options> {
    let text = std::fs::read_to_string(file).map_err(|e| invalid(&format!("[DESIGN] cannot read {}: {e}", file.display())))?;
    files::service(&text, name, file)
}

#[cfg(test)]
mod tests;
