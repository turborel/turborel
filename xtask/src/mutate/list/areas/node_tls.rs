//! The mutations of a node's own files and the offline commands around
//! them (RULES.md R-TEST-9, D3510 to D3516). The export passes over the
//! node's own files by the first part of each path, and a member over a
//! log that is no replica's journal is refused, saying why. The
//! certificates of `tls init` name their keys, `--set` reads a decimal as
//! its text, and the offline user commands add a user of certificates,
//! grant every role of every database and protect a user.

use super::super::{Mutation, Package};

/// The export of a directory holding the node's own files.
const NODE_FILES: &str = "replicated_state::a_node_s_own_files_are_never_exported";
/// A directory kept alone started as a member.
const ALONE: &str = "node_tls::a_database_kept_alone_is_not_started_as_a_member";
/// The key identifiers of `tls init`'s certificates.
const KEY_IDS: &str = "certificates::tests::the_certificates_name_their_keys";
/// A decimal given by `--set`.
const DECIMAL: &str = "config_file::tests::a_decimal_given_a_choice_or_a_text_setting_is_its_text";
/// A service's user set up offline.
const SERVICE: &str = "users::an_operator_sets_up_a_service_s_user_offline";

/// Each mechanism taken away, which its test must then fail.
pub const NODE_TLS: [Mutation; 9] = [
    Mutation {
        name: "node-files-exported",
        package: Package::Core,
        breaks: "the export passes over the lock and the member file alone, so it refuses the node's certificates (RULES.md D3510)",
        file: "src/db/export.rs",
        original: "        if node_own(within) {",
        replacement: "        if within == Path::new(LOCK) || within == Path::new(MEMBER_FILE) {",
        integration: &[NODE_FILES],
        unit: &[],
    },
    Mutation {
        name: "node-files-whole-path",
        package: Package::Core,
        breaks: "a node's own file is told by its whole path, so a file within `tls/` is refused (RULES.md D3510)",
        file: "src/db/export.rs",
        original: "NODE_FILES.iter().any(|own| first.as_os_str() == *own)",
        replacement: "NODE_FILES.iter().any(|own| within.as_os_str() == *own && first.as_os_str() == *own)",
        integration: &[NODE_FILES],
        unit: &[],
    },
    Mutation {
        name: "no-journal-unsaid",
        package: Package::Turboreld,
        breaks: "a log that is no replica's journal fails as malformed, saying nothing of why (RULES.md D3511)",
        file: "replication/src/driver/log/storage.rs",
        original: "        if e.code != Code::Corrupt {",
        replacement: "        if e.code != Code::Api {",
        integration: &[ALONE],
        unit: &[],
    },
    Mutation {
        name: "server-no-authority-key-id",
        package: Package::Turboreld,
        breaks: "the server's certificate names no authority's key (RULES.md D3512)",
        file: "turboreld/src/certificates.rs",
        original: "    server.use_authority_key_identifier_extension = true;",
        replacement: "    server.use_authority_key_identifier_extension = false;",
        integration: &[],
        unit: &[KEY_IDS],
    },
    Mutation {
        name: "server-no-subject-key-id",
        package: Package::Turboreld,
        breaks: "the server's certificate names not its own key, nor says it is no authority (RULES.md D3512)",
        file: "turboreld/src/certificates.rs",
        original: "    server.is_ca = IsCa::ExplicitNoCa;",
        replacement: "    server.is_ca = IsCa::NoCa;",
        integration: &[],
        unit: &[KEY_IDS],
    },
    Mutation {
        name: "set-decimal-approximate",
        package: Package::Turboreld,
        breaks: "`--set` reads 1.2 as the approximate 1.2E0, which a choice refuses (RULES.md D3513)",
        file: "turboreld/src/lib.rs",
        original: "    let value = match (given.parse::<i128>(), decimal(given), given.parse::<f64>()) {",
        replacement: "    let value = match (given.parse::<i128>(), decimal(given).filter(|_| false), given.parse::<f64>()) {",
        integration: &[],
        unit: &[DECIMAL],
    },
    Mutation {
        name: "user-grant-two-roles",
        package: Package::Turboreld,
        breaks: "`user grant` takes MONITOR and BACKUP alone (RULES.md D3515)",
        file: "turboreld/src/users.rs",
        original: "    if !predefined(&role) {",
        replacement: "    if role != MONITOR && role != \"BACKUP\" {",
        integration: &[SERVICE],
        unit: &[],
    },
    Mutation {
        name: "user-protect-not",
        package: Package::Turboreld,
        breaks: "`user protect` leaves the user unprotected (RULES.md D3516)",
        file: "turboreld/src/users.rs",
        original: "    db.set_protected(name, true).map_err(|e| e.to_string())?;",
        replacement: "    db.set_protected(name, false).map_err(|e| e.to_string())?;",
        integration: &[SERVICE],
        unit: &[],
    },
    Mutation {
        name: "user-certificate-password-too",
        package: Package::Turboreld,
        breaks: "`user add NAME --certificate` makes a user that signs in by password too (RULES.md D3514)",
        file: "turboreld/src/users.rs",
        original: "(&[], SignIn::Certificate)",
        replacement: "(b\"x\", SignIn::PasswordOrCertificate)",
        integration: &[SERVICE],
        unit: &[],
    },
];
