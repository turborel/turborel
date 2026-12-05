//! The mutations of a node's own files and the offline commands around
//! them (RULES.md R-TEST-9, D3510 to D3516, D3670). The export passes over
//! the node's own files by the first part of each path, and a member over a
//! log that is no replica's journal is refused, saying why. The member
//! file records what a directory holds as it is made, and a first opening
//! of the other kind is refused before anything is read. The
//! certificates of `tls init` name their keys, `--set` reads a decimal as
//! its text, and the offline user commands add a user of certificates,
//! grant every role of every database and protect a user.

use super::super::{Mutation, Package};

/// The export of a directory holding the node's own files.
const NODE_FILES: &str = "replicated_state::a_node_s_own_files_are_never_exported";
/// A directory made before the member file, kept alone, started as a member.
const BEFORE: &str = "node_tls::a_directory_made_before_the_record_is_refused_by_its_journal";
/// A directory kept alone, its log like a journal, started as a member.
const LIKE_A_JOURNAL: &str = "node_tls::a_database_with_a_log_like_a_journal_is_not_started_as_a_member";
/// Directories made, recording what they hold.
const MADE: &str = "directory_kind::a_directory_made_records_what_it_holds";
/// A database kept alone opened as a member.
const AS_MEMBER: &str = "directory_kind::a_database_kept_alone_is_not_opened_as_a_member";
/// A member opened alone.
const MEMBER_ALONE: &str = "directory_kind::a_member_is_not_opened_alone";
/// A directory made before the member file.
const MADE_BEFORE: &str = "directory_kind::a_directory_made_before_the_record_takes_the_kind_it_opens_as";
/// A kill as the member file is written.
const KILLED: &str = "directory_kind::a_kill_before_the_record_is_synced_leaves_a_directory_that_opens";
/// The key identifiers of `tls init`'s certificates.
const KEY_IDS: &str = "certificates::tests::the_certificates_name_their_keys";
/// A decimal given by `--set`.
const DECIMAL: &str = "config_file::tests::a_decimal_given_a_choice_or_a_text_setting_is_its_text";
/// A service's user set up offline.
const SERVICE: &str = "users::an_operator_sets_up_a_service_s_user_offline";

/// Each mechanism taken away, which its test must then fail.
pub const NODE_TLS: [Mutation; 17] = [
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
        integration: &[BEFORE],
        unit: &[],
    },
    Mutation {
        name: "directory-kind-unchecked",
        package: Package::Core,
        breaks: "a first opening of the other kind than its directory records goes on (RULES.md D3670)",
        file: "src/db/stores/member.rs",
        original: "    if recorded.is_some_and(|recorded| recorded != expected) {",
        replacement: "    if recorded.is_some_and(|recorded| recorded != expected && recorded == expected) {",
        integration: &[AS_MEMBER, MEMBER_ALONE],
        unit: &[],
    },
    Mutation {
        name: "directory-kind-follow-alone",
        package: Package::Core,
        breaks: "a member's first opening expects and records a database kept alone (RULES.md D3670)",
        file: "src/db/stores/member.rs",
        original: "            Mode::Follow => DirectoryKind::Member,",
        replacement: "            Mode::Follow => DirectoryKind::Standalone,",
        integration: &[MADE],
        unit: &[],
    },
    Mutation {
        name: "directory-made-unrecorded",
        package: Package::Core,
        breaks: "a directory made has no member file until it has opened (RULES.md D3670)",
        file: "src/db/files.rs",
        original: "            record_if(&**fs, dir, unrecorded)?;\n            let place",
        replacement: "            let place",
        integration: &[MADE],
        unit: &[],
    },
    Mutation {
        name: "directory-before-unrecorded",
        package: Package::Core,
        breaks: "a directory made before the member file is never recorded, so it stays a guess (RULES.md D3670)",
        file: "src/db/files.rs",
        original: "        record_if(&**fs, dir, unrecorded)?;\n        Ok(opened)",
        replacement: "        Ok(opened)",
        integration: &[MADE_BEFORE],
        unit: &[],
    },
    Mutation {
        name: "directory-staged-kept",
        package: Package::Core,
        breaks: "a staged member file a kill left stays where the record is not written again (RULES.md D3670)",
        file: "src/db/stores/member.rs",
        original: "        let staged = dir.join(MEMBER_STAGED);\n        if fs.exists(&staged)? {\n            fs.remove(&staged)?;\n        }\n",
        replacement: "",
        integration: &[KILLED],
        unit: &[],
    },
    Mutation {
        name: "member-start-files-first",
        package: Package::Turboreld,
        breaks: "a member's start reads a directory kept alone, and clears its files, before its member file is checked (RULES.md D3670)",
        file: "src/db/standby/reopen.rs",
        original: "        self.directory_awaited(&**fs, dir, Mode::Follow)?;\n",
        replacement: "",
        integration: &[LIKE_A_JOURNAL],
        unit: &[],
    },
    Mutation {
        name: "seed-unrecorded",
        package: Package::Core,
        breaks: "a member seeded from a backup has no member file (RULES.md D3670)",
        file: "src/db/backup/seed.rs",
        original: "        record_member_file(&**fs, staged, MEMBER)?;\n",
        replacement: "",
        integration: &["seeding::a_member_is_seeded_from_a_backup_and_the_archive"],
        unit: &[],
    },
    Mutation {
        name: "member-file-alone-names-one",
        package: Package::Replication,
        breaks: "a member file recording a database kept alone is read as naming a member, and refused (RULES.md D3670)",
        file: "replication/src/grouped.rs",
        original: "    if text == STANDALONE || text == MEMBER {",
        replacement: "    if text == MEMBER {",
        integration: &["grouped::a_crash_part_way_is_settled_as_the_node_starts"],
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
