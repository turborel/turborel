//! \[DESIGN\] What a server's TLS offers a peer (RULES.md D2755 to D2757).
//! That is the versions of TLS it takes and the key exchange groups it
//! agrees keys by, in its order of preference.
//!
//! A client's connection takes TLS 1.3 alone, or TLS 1.2 too, as
//! SERVER.TLS_LEAST_VERSION says, and agrees its keys by the groups of
//! SERVER.TLS_KEY_EXCHANGE. A replica's links take TLS 1.3 alone whatever
//! SERVER.TLS_LEAST_VERSION says, at both ends, since every member is
//! Turborel and none needs an older version. They agree their keys by the
//! same groups, so a group made to agree by ML-KEM-1024 alone does so on
//! every link too. Both settings are read as the files are, and a change is
//! taken for the connections and links after, as a change of the files is
//! (`Tls::reload`, `member_tls.rs`).

use std::sync::Arc;

use rustls::SupportedProtocolVersion;
use rustls::crypto::aws_lc_rs::kx_group;
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use turborel::db::Database;
use turborel_protocol::tls::{DEFAULT_GROUPS, Group, LeastVersion, TLS_1_3, group_list, groups};

use crate::settings::{self, TLS_KEY_EXCHANGE, TLS_LEAST_VERSION};

/// \[DESIGN\] TLS 1.3 alone.
const TLS_1_3_ALONE: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

/// What a TLS offers, as the settings write it. It is compared whole, so
/// a change of either is a change to take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The least version taken, `1.2` or `1.3`.
    pub least_version: String,
    /// The key exchange groups, by commas, in order.
    pub key_exchange: String,
}

/// TLS 1.3 alone, by rustls's groups.
impl Default for Offer {
    fn default() -> Offer {
        Offer { least_version: LeastVersion::default().name().to_owned(), key_exchange: group_list(&DEFAULT_GROUPS) }
    }
}

/// The rustls group of `group`, aws-lc-rs's.
fn kx(group: Group) -> &'static dyn SupportedKxGroup {
    match group {
        Group::X25519Mlkem768 => kx_group::X25519MLKEM768,
        Group::Secp256r1Mlkem768 => kx_group::SECP256R1MLKEM768,
        Group::Mlkem768 => kx_group::MLKEM768,
        Group::Mlkem1024 => kx_group::MLKEM1024,
        Group::X25519 => kx_group::X25519,
        Group::Secp256r1 => kx_group::SECP256R1,
        Group::Secp384r1 => kx_group::SECP384R1,
    }
}

impl Offer {
    /// What `db`'s settings offer, SERVER.TLS_LEAST_VERSION and
    /// SERVER.TLS_KEY_EXCHANGE.
    pub fn of(db: &Database) -> Offer {
        Offer { least_version: settings::text(db, TLS_LEAST_VERSION), key_exchange: settings::text(db, TLS_KEY_EXCHANGE) }
    }

    /// It, for a replica's links, TLS 1.3 alone whatever its least version
    /// (RULES.md D2755).
    #[must_use]
    pub fn for_members(&self) -> Offer {
        Offer { least_version: TLS_1_3.to_owned(), ..self.clone() }
    }

    /// The versions it takes.
    ///
    /// # Errors
    ///
    /// rustls's `General` if it names no version.
    pub fn versions(&self) -> Result<&'static [&'static SupportedProtocolVersion], rustls::Error> {
        match LeastVersion::parse(&self.least_version) {
            Some(LeastVersion::Tls12) => Ok(rustls::ALL_VERSIONS),
            Some(LeastVersion::Tls13) => Ok(TLS_1_3_ALONE),
            None => Err(rustls::Error::General(format!("SERVER.TLS_LEAST_VERSION {} names no version", self.least_version))),
        }
    }

    /// aws-lc-rs's cryptography, agreeing keys by its groups alone, in its
    /// order.
    ///
    /// # Errors
    ///
    /// rustls's `General` if its groups are none, unknown or one twice.
    pub fn provider(&self) -> Result<Arc<CryptoProvider>, rustls::Error> {
        let named = groups(&self.key_exchange).map_err(|e| rustls::Error::General(format!("SERVER.TLS_KEY_EXCHANGE: {e}")))?;
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        provider.kx_groups = named.into_iter().map(kx).collect();
        Ok(Arc::new(provider))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2757. The groups offered by default are
    /// rustls's own, of aws-lc-rs with the feature `prefer-post-quantum`,
    /// in its order. So they change with rustls only as this test is
    /// changed.
    #[test]
    fn the_default_groups_are_rustls_own() {
        let ours: Vec<_> = Offer::default().provider().unwrap().kx_groups.iter().map(|g| g.name()).collect();
        let rustls: Vec<_> = rustls::crypto::aws_lc_rs::DEFAULT_KX_GROUPS.iter().map(|g| g.name()).collect();
        assert_eq!(ours, rustls);
    }

    /// Verifies: [DESIGN] RULES.md D2755, D2756. A least version of 1.2
    /// takes TLS 1.2 and 1.3, one of 1.3 takes TLS 1.3 alone, and one of
    /// neither is refused. A replica's links take TLS 1.3 alone whatever
    /// the least version, with the same groups.
    #[test]
    fn the_least_version_says_the_versions_taken() {
        let older = Offer { least_version: "1.2".to_owned(), key_exchange: "MLKEM1024".to_owned() };
        assert_eq!(older.versions().unwrap(), rustls::ALL_VERSIONS);
        assert_eq!(Offer::default().versions().unwrap(), TLS_1_3_ALONE);
        assert_eq!(older.for_members().versions().unwrap(), TLS_1_3_ALONE);
        assert_eq!(older.for_members().key_exchange, "MLKEM1024");
        assert!(Offer { least_version: "1.1".to_owned(), ..Offer::default() }.versions().is_err());
        assert!(Offer { key_exchange: String::new(), ..Offer::default() }.provider().is_err());
    }
}
