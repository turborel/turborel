//! The mutations of what TLS offers (RULES.md R-TEST-9, D2755 to D2759). A
//! replica's links take TLS 1.3 alone whatever the clients' least version.
//! The server takes TLS 1.2 only when SERVER.TLS_LEAST_VERSION says, and
//! agrees keys by the groups of SERVER.TLS_KEY_EXCHANGE, a list that names
//! no group twice. The client takes TLS 1.3 alone and the groups it is
//! given unless told, and verifies a certificate of ML-DSA.

use super::super::{Mutation, Package};

/// The server's offer.
const OFFER: &str = "server/src/tls/offer.rs";
/// The client's offer.
const CLIENT_OFFER: &str = "client/src/tls/offer.rs";
/// The unit test of the versions the server's offer takes.
const VERSIONS: &str = "tls::offer::tests::the_least_version_says_the_versions_taken";
/// The test of the groups a server agrees keys by.
const GROUPS: &str = "offered::the_server_agrees_keys_by_the_groups_set";

/// Each mechanism taken away, which its test must then fail.
pub const TLS_OFFER: [Mutation; 7] = [
    Mutation {
        name: "member-links-take-tls-1-2",
        package: Package::Server,
        breaks: "a replica's links take TLS 1.2 where the clients' least version is 1.2, a version to force a link down to",
        file: OFFER,
        original: "        Offer { least_version: TLS_1_3.to_owned(), ..self.clone() }",
        replacement: "        Offer { least_version: if TLS_1_3.is_empty() { String::new() } else { self.least_version.clone() }, ..self.clone() }",
        integration: &[],
        unit: &[VERSIONS, "replication::member_tls::tests::a_member_links_by_tls_1_3_alone"],
    },
    Mutation {
        name: "server-takes-tls-1-2-unasked",
        package: Package::Server,
        breaks: "the server takes TLS 1.2 though SERVER.TLS_LEAST_VERSION is 1.3",
        file: OFFER,
        original: "            Some(LeastVersion::Tls13) => Ok(TLS_1_3_ALONE),",
        replacement: "            Some(LeastVersion::Tls13) => Ok(rustls::ALL_VERSIONS),",
        integration: &["offered::the_server_takes_tls_1_2_only_when_set"],
        unit: &[VERSIONS],
    },
    Mutation {
        name: "server-groups-ignored",
        package: Package::Server,
        breaks: "the server agrees keys by rustls's groups whatever SERVER.TLS_KEY_EXCHANGE names",
        file: OFFER,
        original: "        provider.kx_groups = named.into_iter().map(kx).collect();",
        replacement: "        provider.kx_groups.retain(|_| !named.is_empty());",
        integration: &[GROUPS],
        unit: &["replication::member_tls::tests::member_links_agree_by_the_groups_set_and_take_ml_dsa"],
    },
    Mutation {
        name: "setting-word-twice",
        package: Package::Core,
        breaks: "a setting of words takes a word twice, as SERVER.TLS_KEY_EXCHANGE of one group named twice",
        file: "src/settings/kind.rs",
        original: "        if !words.contains(&word.as_str()) || taken.contains(&word) {",
        replacement: "        if !words.contains(&word.as_str()) {",
        integration: &[],
        unit: &["settings::tests::a_value_of_words_is_some_of_them_in_order"],
    },
    Mutation {
        name: "client-takes-tls-1-2-untold",
        package: Package::Client,
        breaks: "the client takes TLS 1.2 though not told to",
        file: CLIENT_OFFER,
        original: "        LeastVersion::Tls13 => TLS_1_3_ALONE,",
        replacement: "        LeastVersion::Tls13 => rustls::ALL_VERSIONS,",
        integration: &[],
        unit: &["tls::offer::tests::a_client_offers_tls_1_3_and_rustls_groups_by_default"],
    },
    Mutation {
        name: "client-groups-ignored",
        package: Package::Server,
        breaks: "the client offers rustls's groups whatever it is told, so one told MLKEM1024 alone never agrees by it with a server of it alone",
        file: CLIENT_OFFER,
        original: "    provider.kx_groups = offer.key_exchange.iter().copied().map(kx).collect();",
        replacement: "",
        integration: &[GROUPS],
        unit: &[],
    },
    Mutation {
        name: "client-refuses-ml-dsa",
        package: Package::Server,
        breaks: "the client verifies no signature of ML-DSA, so a server presenting a certificate of ML-DSA-87 is never reached",
        file: CLIENT_OFFER,
        original: "    let mut provider = rustls::crypto::aws_lc_rs::default_provider();\n",
        replacement: "    let mut provider = rustls::crypto::aws_lc_rs::default_provider();\n    provider.signature_verification_algorithms.all = provider.signature_verification_algorithms.all.split_at(19).0;\n    provider.signature_verification_algorithms.mapping = provider.signature_verification_algorithms.mapping.split_at(10).0;\n",
        integration: &["offered::a_server_presents_a_certificate_of_ml_dsa_87"],
        unit: &[],
    },
];
