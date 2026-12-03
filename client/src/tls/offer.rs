//! \[DESIGN\] What the client's TLS offers a server (RULES.md D2758), with
//! the feature `tls`. It takes TLS 1.3 alone unless told to take TLS 1.2
//! too, and offers the key exchange groups it is given, in their order,
//! sharing a key for the first. By default they are rustls's own, the
//! hybrid of X25519 and ML-KEM-768 first. A server that takes neither the
//! version nor a group offered fails the handshake (SQLSTATE 08006).

use std::sync::Arc;

use rustls::crypto::SupportedKxGroup;
use rustls::crypto::aws_lc_rs::kx_group;
use rustls::{ClientConfig, ConfigBuilder, SupportedProtocolVersion, WantsVerifier};

use crate::connection::{Result, failed};
use crate::settings::{Group, LeastVersion, TlsOffer};

/// \[DESIGN\] TLS 1.3 alone.
const TLS_1_3_ALONE: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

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

/// The versions of TLS `least` takes.
fn versions(least: LeastVersion) -> &'static [&'static SupportedProtocolVersion] {
    match least {
        LeastVersion::Tls12 => rustls::ALL_VERSIONS,
        LeastVersion::Tls13 => TLS_1_3_ALONE,
    }
}

/// A client's TLS offering as `offer` says, its trust not yet chosen.
///
/// # Errors
///
/// A connection failure if `offer` names no group, or rustls cannot make
/// it.
pub(crate) fn builder(offer: &TlsOffer) -> Result<ConfigBuilder<ClientConfig, WantsVerifier>> {
    if offer.key_exchange.is_empty() {
        return Err(failed("[DESIGN] TLS offers no key exchange group"));
    }
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = offer.key_exchange.iter().copied().map(kx).collect();
    let built = ClientConfig::builder_with_provider(Arc::new(provider)).with_protocol_versions(versions(offer.least_version));
    built.map_err(|e| failed(&format!("[DESIGN] cannot make TLS: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2758. A client takes TLS 1.3 alone by
    /// default, and TLS 1.2 too only when told. Its groups by default are
    /// rustls's own, of aws-lc-rs with the feature `prefer-post-quantum`,
    /// in its order, and none is refused.
    #[test]
    fn a_client_offers_tls_1_3_and_rustls_groups_by_default() {
        let offer = TlsOffer::default();
        assert_eq!((versions(offer.least_version), versions(LeastVersion::Tls12)), (TLS_1_3_ALONE, rustls::ALL_VERSIONS));
        let ours: Vec<_> = offer.key_exchange.iter().map(|g| kx(*g).name()).collect();
        let rustls: Vec<_> = rustls::crypto::aws_lc_rs::DEFAULT_KX_GROUPS.iter().map(|g| g.name()).collect();
        assert_eq!(ours, rustls);
        assert!(builder(&TlsOffer { key_exchange: Vec::new(), ..offer }).is_err());
    }
}
