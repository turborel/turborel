//! \[DESIGN\] Connection settings as text (RULES.md D202). `Options` is a
//! layer of settings each named by one of `KEYS`, as a program, a URI, a
//! service's section or the environment gives them. The layers are laid
//! one over another, each setting taken from the first that has it, then
//! read into `Settings`.

use std::collections::BTreeMap;

use crate::connection::Result;

use super::invalid;

/// The settings' names, as the program, a URI's query and a service file
/// write them.
pub const HOST: &str = "host";
/// See `HOST`.
pub const PORT: &str = "port";
/// See `HOST`.
pub const USER: &str = "user";
/// See `HOST`.
pub const PASSWORD: &str = "password";
/// See `HOST`.
pub const TLS_MODE: &str = "tls_mode";
/// See `HOST`.
pub const CHANNEL_BINDING: &str = "channel_binding";
/// See `HOST`.
pub const APPLICATION_NAME: &str = "application_name";
/// See `HOST`.
pub const CONNECT_TIMEOUT: &str = "connect_timeout";
/// See `HOST`.
pub const SERVICE: &str = "service";
/// See `HOST`.
pub const SERVICE_FILE: &str = "service_file";
/// See `HOST`.
pub const PASSFILE: &str = "passfile";
/// See `HOST`.
pub const TARGET: &str = "target";
/// See `HOST`.
pub const LOAD_BALANCE: &str = "load_balance";
/// See `HOST`.
pub const TLS_ROOTS: &str = "tls_roots";
/// See `HOST`.
pub const TLS_SYSTEM_ROOTS: &str = "tls_system_roots";
/// See `HOST`.
pub const TLS_CERTIFICATE: &str = "tls_certificate";
/// See `HOST`.
pub const TLS_KEY: &str = "tls_key";
/// See `HOST`.
pub const SERVER_NAME: &str = "server_name";
/// See `HOST`. The least version of TLS taken, 1.2 or 1.3 (RULES.md
/// D2758).
pub const TLS_LEAST_VERSION: &str = "tls_least_version";
/// See `HOST`. The key exchange groups offered, by commas, in order
/// (RULES.md D2758).
pub const TLS_KEY_EXCHANGE: &str = "tls_key_exchange";
/// See `HOST`. \[EXTENSION\] The database the session is of, among those
/// the server serves, or none for its default (RULES.md D1550).
pub const DATABASE: &str = "database";
/// See `HOST`. \[EXTENSION\] The role the session sets as it signs in, as
/// SET ROLE of it would, or none (RULES.md D2605).
pub const ROLE: &str = "role";
/// See `HOST`. \[EXTENSION\] The range of a cluster the session is of, a
/// whole number from 1, so a node that does not write it sends the
/// connection on to the node that does (RULES.md D3610).
pub const RANGE: &str = "range";

/// Every setting's name.
pub const KEYS: [&str; 23] = [
    HOST,
    PORT,
    USER,
    PASSWORD,
    TLS_MODE,
    CHANNEL_BINDING,
    APPLICATION_NAME,
    CONNECT_TIMEOUT,
    SERVICE,
    SERVICE_FILE,
    PASSFILE,
    TARGET,
    LOAD_BALANCE,
    TLS_ROOTS,
    TLS_SYSTEM_ROOTS,
    TLS_CERTIFICATE,
    TLS_KEY,
    SERVER_NAME,
    TLS_LEAST_VERSION,
    TLS_KEY_EXCHANGE,
    DATABASE,
    ROLE,
    RANGE,
];

/// The environment's variables, each the setting it gives.
pub const ENVIRONMENT: [(&str, &str); 14] = [
    ("TURBOREL_HOST", HOST),
    ("TURBOREL_PORT", PORT),
    ("TURBOREL_USER", USER),
    ("TURBOREL_PASSWORD", PASSWORD),
    ("TURBOREL_TLS_MODE", TLS_MODE),
    // The authorities `verify-full`, the default, trusts, so a first
    // connection of a shell names its server's once (RULES.md D3214).
    ("TURBOREL_TLS_ROOTS", TLS_ROOTS),
    ("TURBOREL_APPLICATION_NAME", APPLICATION_NAME),
    ("TURBOREL_CONNECT_TIMEOUT", CONNECT_TIMEOUT),
    ("TURBOREL_SERVICE", SERVICE),
    ("TURBOREL_SERVICE_FILE", SERVICE_FILE),
    ("TURBOREL_PASSFILE", PASSFILE),
    ("TURBOREL_DATABASE", DATABASE),
    ("TURBOREL_ROLE", ROLE),
    ("TURBOREL_RANGE", RANGE),
];

/// A layer of connection settings, each by its name.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Options {
    values: BTreeMap<&'static str, String>,
}

impl std::fmt::Debug for Options {
    /// Never the password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = self.values.iter().map(|(k, v)| (*k, if *k == PASSWORD { "..." } else { v.as_str() }));
        f.debug_map().entries(shown).finish()
    }
}

impl Options {
    /// No settings.
    pub fn new() -> Options {
        Options::default()
    }

    /// Sets `key` to `value`.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08001 if `key` names no setting.
    pub fn set(&mut self, key: &str, value: &str) -> Result<&mut Options> {
        let known = KEYS.iter().find(|k| **k == key).ok_or_else(|| invalid(&format!("[DESIGN] {key} is no connection setting")))?;
        self.values.insert(known, value.to_owned());
        Ok(self)
    }

    /// The value of `key`, if set.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Whether none is set.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// These settings, laid over `lower`. Each of `lower`'s is kept where
    /// these have none.
    #[must_use]
    pub fn over(&self, lower: &Options) -> Options {
        let mut values = lower.values.clone();
        values.extend(self.values.iter().map(|(k, v)| (*k, v.clone())));
        Options { values }
    }

    /// The settings the environment gives, `variable` reading each of
    /// `ENVIRONMENT`'s variables. An empty one gives none.
    pub fn environment(variable: impl Fn(&str) -> Option<String>) -> Options {
        let mut values = BTreeMap::new();
        for (name, key) in ENVIRONMENT {
            if let Some(value) = variable(name).filter(|v| !v.is_empty()) {
                values.insert(key, value);
            }
        }
        Options { values }
    }
}
