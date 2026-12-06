//! The Turborel server (RULES.md D42). It serves a database's sessions to
//! clients over a network, many at once. `turboreld` runs one. A program
//! that embeds the database may serve it too, beside its own sessions. A
//! server serves other databases beside its default, each apart from the
//! others (`databases`, RULES.md D1551).
//!
//! It adds four extension points to the database's (RULES.md R-SAFE-3).
//! `auth::Authenticator` is how clients prove who they are.
//! `transport::Listener` is where connections come from, and
//! `transport::Transport` the stream each one is. `server::Protocol` is how
//! they are spoken to.

pub mod auth;
mod cancels;
pub mod certificate;
pub mod cluster;
pub mod databases;
pub mod descriptors;
mod extensions;
mod holding;
pub mod keepalive;
mod limit;
pub mod listening;
pub mod log;
pub mod logins;
pub mod native;
/// \[EXTENSION\] The cryptography of extension packages (RULES.md D173),
/// which the program serving a database gives it
/// (`Database::set_package_crypto`).
pub use turborel_protocol::packages;
pub mod password;
pub mod replication;
pub mod runtime;
pub mod scram;
pub mod server;
pub mod settings;
pub mod shown;
mod thread_clock;
pub mod tls;
mod told;
pub mod transport;
