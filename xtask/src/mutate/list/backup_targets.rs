//! The mutations of the node's bound on where backups go, BACKUP.TARGETS
//! (RULES.md R-TEST-9, D3050 to D3055). Of the list, one that allows every
//! target, a `..` step let through, a prefix held past a step's end, a
//! scheme compared as any other, links not followed and ARCHIVE.TARGET not
//! allowed. Of the statements, a backup and SET DATABASE of ARCHIVE.TARGET
//! not held, and SQL setting the list. Of the program, SIGHUP not taking
//! it again and a reload telling a reset it did not make. Of the server,
//! SERVER not showing it.

use super::{Mutation, Package};

/// The file of the comparison.
const ALLOWED: &str = "src/backup/allowed.rs";
/// The core's test of a backup holder held to the list.
const LISTED: &str = "backups::targets::a_backup_holder_backs_up_only_to_a_listed_target";
/// The core's test of the owner held and not widening it.
const OWNER: &str = "backups::targets::the_owner_is_held_to_the_targets_and_cannot_widen_them";

/// The mutations of BACKUP.TARGETS.
pub const BACKUP_TARGETS: [Mutation; 12] = [
    Mutation {
        name: "targets-allow-all",
        package: Package::Core,
        breaks: "a list given allows every target, as an empty one does",
        file: ALLOWED,
        original: "    if entries.is_empty() {\n        return Ok(());\n    }\n",
        replacement: "    if entries.len() < usize::MAX {\n        return Ok(());\n    }\n",
        integration: &[LISTED, OWNER],
        unit: &["backup::allowed::tests::a_listed_directory_holds_what_is_below_it"],
    },
    Mutation {
        name: "targets-climb",
        package: Package::Core,
        breaks: "a location taking a '..' step is compared as any other",
        file: ALLOWED,
        original: "if place.rest.split(STEPS).any(|step| step == UP) {",
        replacement: "if place.rest.split(STEPS).any(|step| step == UP) && place.rest.is_empty() {",
        integration: &[OWNER],
        unit: &["backup::allowed::tests::a_location_never_climbs_out_of_its_prefix"],
    },
    Mutation {
        name: "targets-step-end",
        package: Package::Core,
        breaks: "a listed prefix holds a location it begins in the middle of a step",
        file: ALLOWED,
        original: "ends_a_step(prefix) || after.is_empty() || after.starts_with(STEPS)",
        replacement: "ends_a_step(prefix) || after.is_empty() || !after.starts_with(STEPS)",
        integration: &[LISTED],
        unit: &["backup::allowed::tests::a_scheme_is_compared_whole_and_its_rest_by_steps"],
    },
    Mutation {
        name: "targets-scheme",
        package: Package::Core,
        breaks: "a listed scheme holds a location of another scheme",
        file: ALLOWED,
        original: "    if entry.scheme != place.scheme {\n        return false;\n    }\n",
        replacement: "",
        integration: &[],
        unit: &["backup::allowed::tests::a_scheme_is_compared_whole_and_its_rest_by_steps"],
    },
    Mutation {
        name: "targets-links",
        package: Package::Core,
        breaks: "a directory is compared as written, a link inside a listed one to one outside allowed",
        file: ALLOWED,
        original: "let mut found = std::fs::canonicalize(there).ok()?;",
        replacement: "let mut found = there.to_path_buf();",
        integration: &[],
        unit: &["backup::allowed::tests::a_location_never_climbs_out_of_its_prefix"],
    },
    Mutation {
        name: "targets-archive",
        package: Package::Core,
        breaks: "ARCHIVE.TARGET is refused as any target not listed",
        file: ALLOWED,
        original: "let archive = Some(archive.trim()).filter(|a| !a.is_empty());",
        replacement: "let archive = Some(archive.trim()).filter(|a| a.is_empty());",
        integration: &[OWNER],
        unit: &["backup::allowed::tests::the_archive_target_is_always_allowed"],
    },
    Mutation {
        name: "targets-backup-unheld",
        package: Package::Core,
        breaks: "BACKUP DATABASE goes to any target, the list not looked at",
        file: "src/db/backup/statements.rs",
        original: "                self.as_backer(\"BACKUP DATABASE\")?;\n                self.db.target_allowed(location)?;\n",
        replacement: "                self.as_backer(\"BACKUP DATABASE\")?;\n",
        integration: &[LISTED, OWNER],
        unit: &[],
    },
    Mutation {
        name: "targets-archive-set",
        package: Package::Core,
        breaks: "SET DATABASE sets ARCHIVE.TARGET to a location the list does not hold",
        file: "src/db/session.rs",
        original: "        self.db.archive_target_allowed(&definition.name, &v)?;\n",
        replacement: "",
        integration: &[OWNER],
        unit: &[],
    },
    Mutation {
        name: "targets-sql-sets",
        package: Package::Core,
        breaks: "SQL sets BACKUP.TARGETS, so the owner widens it",
        file: "src/settings/plugins.rs",
        original: "    \"BACKUP.TARGETS\",\n",
        replacement: "    \"BACKUP.TARGETS.NONE\",\n",
        integration: &[OWNER],
        unit: &[],
    },
    Mutation {
        name: "targets-sighup",
        package: Package::Turboreld,
        breaks: "SIGHUP leaves BACKUP.TARGETS as it was, the file changed",
        file: "turboreld/src/held.rs",
        original: "\"DATABASE.HOLD_MESSAGE\", \"BACKUP.TARGETS\"];",
        replacement: "\"DATABASE.HOLD_MESSAGE\", \"BACKUP.NONE\"];",
        integration: &[],
        unit: &["held::tests::a_reload_takes_the_targets_of_backups_from_the_file"],
    },
    Mutation {
        name: "targets-reload-resets-defaults",
        package: Package::Turboreld,
        breaks: "a reload puts back to its default a setting at its default already, telling a change it did not make",
        file: "turboreld/src/held.rs",
        original: "let mut gone: Vec<_> = gone.into_iter().filter(|(name, _)| self.is_set(name)).collect();",
        replacement: "let mut gone: Vec<_> = gone.into_iter().filter(|(name, _)| self.is_set(name) || true).collect();",
        integration: &[],
        unit: &["held::tests::a_reload_tells_no_refusal_without_its_message", "held::tests::retakes_run_one_at_a_time"],
    },
    Mutation {
        name: "targets-not-shown",
        package: Package::Server,
        breaks: "SERVER shows no targets, whatever the node holds",
        file: "server/src/shown/server.rs",
        original: "Value::Char(seen.state.settings().word(BACKUP_TARGETS).into()),",
        replacement: "Value::Char(seen.state.settings().word(BACKUP_TARGETS).get(..0).unwrap_or_default().into()),",
        integration: &["shown::a_server_shows_the_targets_of_backups"],
        unit: &[],
    },
];
