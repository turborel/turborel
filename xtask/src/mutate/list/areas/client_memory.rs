//! The mutations of a client's certificate and key held in memory (RULES.md
//! R-TEST-9, D2560 to D2562). An identity's key must be its certificate's,
//! credentials come before the files and are presented, one expired is
//! refused before connecting, and a replacement reaches the connections
//! made after. The protocol's DER reader writes a subject last part first
//! with its characters escaped, and reads a UTCTime's year by RFC 5280's
//! pivot and the Gregorian calendar's leap years.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const CLIENT_MEMORY: [Mutation; 9] = [
    Mutation {
        name: "memory-key-unchecked",
        package: Package::Server,
        breaks: "an identity takes a key that is not its certificate's (RULES.md D2560)",
        file: "client/src/tls/identity.rs",
        original: "    CertifiedKey::from_der(chain, key, &rustls::crypto::aws_lc_rs::default_provider())",
        replacement: "    Ok(CertifiedKey::new(chain, rustls::crypto::aws_lc_rs::sign::any_supported_type(&key)?))",
        integration: &["client::tls_memory::a_key_not_of_its_certificate_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "memory-credentials-unused",
        package: Package::Server,
        breaks: "a connection's TLS presents the files and never the credentials held in memory (RULES.md D2560)",
        file: "client/src/tls/modes.rs",
        original: "    if let Some(held) = files.held_at(std::time::SystemTime::now())? {",
        replacement: "    if let Some(held) = files.held_at(std::time::SystemTime::now())?.filter(|_| false) {",
        integration: &[
            "client::tls_memory::a_certificate_held_in_memory_signs_in_and_touches_no_file",
            "client::tls_memory::an_expired_certificate_is_refused_before_connecting",
        ],
        unit: &[],
    },
    Mutation {
        name: "memory-credentials-not-a-certificate",
        package: Package::Server,
        breaks: "settings holding credentials alone ask to be trusted rather than prove the user by certificate (RULES.md D2560)",
        file: "client/src/settings.rs",
        original: "        if self.credentials.is_some() {",
        replacement: "        if self.credentials.is_some() && self.certificate.is_some() {",
        integration: &["client::tls_memory::a_certificate_held_in_memory_signs_in_and_touches_no_file"],
        unit: &[],
    },
    Mutation {
        name: "memory-expiry-unchecked",
        package: Package::Client,
        breaks: "a certificate held in memory that expired is presented (RULES.md D2561)",
        file: "client/src/tls/identity.rs",
        original: "is_some_and(|end| end < now)",
        replacement: "is_some_and(|end| end < now && end < SystemTime::UNIX_EPOCH)",
        integration: &[],
        unit: &["tls::identity::tests::a_certificate_expires_after_its_last_second"],
    },
    Mutation {
        name: "memory-not-replaced",
        package: Package::Server,
        breaks: "credentials replaced keep the identity they held (RULES.md D2562)",
        file: "client/src/tls/identity.rs",
        original: "        *self.held.lock().map_err(|_| poisoned())? = identity;",
        replacement: "        drop((self.held.lock().map_err(|_| poisoned())?, identity));",
        integration: &["client::tls_memory::credentials_are_replaced_in_a_pool"],
        unit: &[],
    },
    Mutation {
        name: "der-utc-pivot",
        package: Package::Protocol,
        breaks: "a UTCTime's year 50 is read as 2050 (RULES.md D2561, RFC 5280 §4.1.2.5.1)",
        file: "protocol/src/der/time.rs",
        original: "    } else if year >= UTC_PIVOT {",
        replacement: "    } else if year > UTC_PIVOT {",
        integration: &[],
        unit: &["der::time::tests::a_utc_time_pivots_at_fifty"],
    },
    Mutation {
        name: "der-every-fourth-leap",
        package: Package::Protocol,
        breaks: "every year divisible by four is a leap year, 1900 among them (RULES.md D2561)",
        file: "protocol/src/der/time.rs",
        original: "(!year.is_multiple_of(LEAP_SKIPPED) || year.is_multiple_of(LEAP_KEPT))",
        replacement: "(!year.is_multiple_of(LEAP_SKIPPED) || year.is_multiple_of(LEAP_EVERY))",
        integration: &[],
        unit: &["der::time::tests::a_time_not_of_the_profile_is_none"],
    },
    Mutation {
        name: "der-name-first-part-first",
        package: Package::Protocol,
        breaks: "a subject is written first part first (RULES.md D2561, RFC 4514 §2.1)",
        file: "protocol/src/der/name.rs",
        original: "    for relative in all.iter().rev() {",
        replacement: "    for relative in all.iter() {",
        integration: &[],
        unit: &["der::name::tests::a_name_is_written_last_first_by_short_names", "der::certificate::tests::a_certificate_is_described"],
    },
    Mutation {
        name: "der-name-unescaped",
        package: Package::Protocol,
        breaks: "a subject's special characters are written unescaped (RULES.md D2561, RFC 4514 §2.4)",
        file: "protocol/src/der/name.rs",
        original: "        if edge || ESCAPED.contains(&c) {",
        replacement: "        if edge {",
        integration: &[],
        unit: &["der::name::tests::special_characters_are_escaped"],
    },
];
