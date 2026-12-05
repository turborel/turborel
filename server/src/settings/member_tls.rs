//! \[EXTENSION\] The settings by which a replica's links to the other
//! members are secured (RULES.md D57, D1625). They are the node's own. A
//! member presents REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY to
//! the others, or SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY where neither
//! is set, and takes only a member the authorities of REPLICATION.CA
//! verify. The files are read before the database is opened, and taken
//! again for the links made after a change (RULES.md D1627,
//! `replication/member_tls.rs`).

use turborel::settings::{Definition, Effect, Kind, ON, SWITCHES};
use turborel::value::Value;

use super::{MAX_TEXT, addressed, node};

/// \[EXTENSION\] The PEM file of the members' certificates' authorities.
pub const REPLICATION_CA: &str = "REPLICATION.CA";
/// \[EXTENSION\] Whether the members secure their frames by mutual TLS, ON,
/// or OFF for a group on one machine, as in tests.
pub const REPLICATION_TLS: &str = "REPLICATION.TLS";
/// \[EXTENSION\] The PEM file of the certificate chain this node presents
/// to the other members, or empty for SERVER.TLS_CERTIFICATE's.
pub const REPLICATION_TLS_CERTIFICATE: &str = "REPLICATION.TLS_CERTIFICATE";
/// \[EXTENSION\] The PEM file of the private key of
/// `REPLICATION_TLS_CERTIFICATE`, or empty for SERVER.TLS_KEY's.
pub const REPLICATION_TLS_KEY: &str = "REPLICATION.TLS_KEY";

/// A file of the node's, named by text, taken again for the links made
/// after a change (RULES.md D1627). It names a file the members are secured
/// by, so its value is seen as the members' addresses are (RULES.md D3520).
fn taken_again(name: &str, doc: &str) -> Definition {
    let effect = Effect::Connection;
    Definition { effect, ..addressed(name, Kind::Text { max: MAX_TEXT }, Value::Char(String::new().into()), doc) }
}

/// The settings of the links' TLS, as `declare_replication` declares them.
pub(super) fn definitions() -> [Definition; 4] {
    [
        taken_again(
            REPLICATION_CA,
            "The PEM file of the authorities the members' certificates are verified against, taken again for the links made after a change.",
        ),
        node(
            REPLICATION_TLS,
            Kind::Choice(SWITCHES),
            Value::Char(ON.into()),
            "Whether the members secure their frames to each other by mutual TLS, ON; OFF only for a group on one machine, as in tests.",
        ),
        taken_again(
            REPLICATION_TLS_CERTIFICATE,
            "The PEM file of the certificate chain this node presents to the other members, both as it connects to one and as one connects to it, taken again for the links made after a change; empty, SERVER.TLS_CERTIFICATE's. It is set with REPLICATION.TLS_KEY or not at all.",
        ),
        taken_again(
            REPLICATION_TLS_KEY,
            "The PEM file of the private key of REPLICATION.TLS_CERTIFICATE, taken again for the links made after a change; empty, SERVER.TLS_KEY's.",
        ),
    ]
}
