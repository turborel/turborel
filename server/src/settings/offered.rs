//! \[DESIGN\] The settings of what the server's TLS offers a peer (RULES.md
//! D2756, D2757). One is the least version of TLS a client's connection
//! takes, the other the key exchange groups the server agrees keys by, in
//! its order. Each is read as a connection is secured, a change taken for
//! those after, as a change of the files is (`tls/offer.rs`). A replica's
//! links take the groups too, and TLS 1.3 alone whatever the least version
//! (RULES.md D2755). Both are the node's (D4103).

use turborel::settings::{Definition, Effect, Kind};
use turborel::value::Value;
use turborel_protocol::tls::{DEFAULT_GROUPS, GROUP_NAMES, LEAST_VERSIONS, LeastVersion, group_list};

use super::{own, setting};

/// \[DESIGN\] The least version of TLS a client's connection takes, 1.2 or
/// 1.3.
pub const TLS_LEAST_VERSION: &str = "SERVER.TLS_LEAST_VERSION";
/// \[DESIGN\] The key exchange groups the server agrees keys by, by commas,
/// in its order of preference.
pub const TLS_KEY_EXCHANGE: &str = "SERVER.TLS_KEY_EXCHANGE";

/// The settings of what TLS offers, as `declare` declares them.
pub(super) fn definitions() -> [Definition; 2] {
    [
        own(setting(
            TLS_LEAST_VERSION,
            Kind::Choice(LEAST_VERSIONS),
            Value::Char(LeastVersion::default().name().into()),
            Effect::Connection,
            "The least version of TLS a client's connection takes, 1.3 alone or 1.2 too, read as each connection is secured; a replica's links take 1.3 alone whatever it says.",
        )),
        own(setting(
            TLS_KEY_EXCHANGE,
            Kind::Words(GROUP_NAMES),
            Value::Char(group_list(&DEFAULT_GROUPS).into()),
            Effect::Connection,
            "The key exchange groups TLS agrees keys by, by commas, in the order the server prefers them, read as each connection is secured and each link between members is made or taken. MLKEM1024 alone agrees by ML-KEM-1024, as CNSA 2.0 asks.",
        )),
    ]
}
