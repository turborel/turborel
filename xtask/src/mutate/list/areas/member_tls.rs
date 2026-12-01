//! The mutations of the certificates a replica group's members present to
//! each other (RULES.md R-TEST-9, D1625 to D1627). A member presents its
//! own pair where set, and refuses half of it. Its certificate must serve
//! both ends of mutual TLS, as its extended key usage says. Its files are
//! taken again as their settings change, and on SIGHUP.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const MEMBER_TLS: [Mutation; 6] = [
    Mutation {
        name: "member-pair-ignored",
        package: Package::Server,
        breaks: "a member presents the server's certificate though its own pair is set (RULES.md D1625)",
        file: "server/src/replication/member_tls.rs",
        original: "        let own = !chain.is_empty() || !key.is_empty();",
        replacement: "        let own = false;",
        integration: &["member_certificates::members_and_clients_are_shown_certificates_of_their_own"],
        unit: &["replication::member_tls::tests::a_member_presents_its_own_pair_or_else_the_servers"],
    },
    Mutation {
        name: "member-half-pair-taken",
        package: Package::Server,
        breaks: "one of REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY set alone is not refused as such (RULES.md D1625)",
        file: "server/src/replication/member_tls.rs",
        original: "        if self.own && named(&self.chain) != named(&self.key) {",
        replacement: "        if false {",
        integration: &["member_certificates::a_members_certificate_is_taken_again"],
        unit: &["replication::member_tls::tests::one_of_the_pair_alone_is_refused"],
    },
    Mutation {
        name: "member-usage-unchecked",
        package: Package::Server,
        breaks: "a member's certificate lacking serverAuth or clientAuth is taken (RULES.md D1626)",
        file: "server/src/replication/member_tls.rs",
        original: "    if lacking.is_empty() {",
        replacement: "    if true {",
        integration: &[],
        unit: &["replication::member_tls::tests::a_member_certificate_serves_both_ends"],
    },
    Mutation {
        name: "member-files-never-retaken",
        package: Package::Server,
        breaks: "a member's files are not taken again as their settings change (RULES.md D1627)",
        file: "server/src/replication/member_tls.rs",
        original: "        if changed {",
        replacement: "        if false {",
        integration: &["member_certificates::a_members_certificate_is_taken_again"],
        unit: &["replication::member_tls::tests::the_member_files_are_taken_again"],
    },
    Mutation {
        name: "extended-key-usage-unread",
        package: Package::Server,
        breaks: "a certificate's extended key usage is passed over, so every certificate serves any purpose (RULES.md D1626)",
        file: "server/src/tls/usage.rs",
        original: "        if id != EXTENDED_KEY_USAGE {",
        replacement: "        if true {",
        integration: &[],
        unit: &[
            "tls::usage::tests::the_purposes_a_certificate_lists_are_read",
            "replication::member_tls::tests::a_member_certificate_serves_both_ends",
        ],
    },
    Mutation {
        name: "member-files-not-retaken-on-hangup",
        package: Package::Turboreld,
        breaks: "SIGHUP does not take a member's files again (RULES.md D1627)",
        file: "turboreld/src/signals.rs",
        original: "            let _taken = member.reload_tls();",
        replacement: "            let _taken = member;",
        integration: &["member_hangup::sighup_takes_a_members_certificate_again"],
        unit: &[],
    },
];
