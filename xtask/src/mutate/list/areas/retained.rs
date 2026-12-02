//! Mutations of the bytes a database keeps of its history, as
//! INFORMATION_SCHEMA.RETAINED_HISTORY shows them (RULES.md R-TEST-9,
//! D2530 to D2532), each breaking one mechanism.

use super::super::{Mutation, Package};

/// The test of the archive's and the backups' counts.
const HELD: &str = "backups::held::the_archive_and_backups_are_counted_as_a_walk_finds";

/// Each mechanism of the count broken alone, and the tests that fail.
pub const RETAINED: [Mutation; 6] = [
    Mutation {
        name: "retained-owner-alone",
        package: Package::Core,
        breaks: "a user granted MONITOR sees no row of RETAINED_HISTORY (D2530)",
        file: "src/system/retained.rs",
        original: "        if !seen.may_monitor() {",
        replacement: "        if !seen.is_owner() {",
        integration: &[HELD],
        unit: &[],
    },
    Mutation {
        name: "retained-any-backup-counted",
        package: Package::Core,
        breaks: "a backup counts its bytes whatever its state, running, failed or gone (D2531)",
        file: "src/db/backup/history/held.rs",
        original: "let counted = if b.state == BackupState::Completed { b.bytes } else { 0 };",
        replacement: "let counted = b.bytes;",
        integration: &[HELD],
        unit: &["db::backup::history::held::tests::backups_count_once_completed_and_segments_until_removed"],
    },
    Mutation {
        name: "retained-removed-kept",
        package: Package::Core,
        breaks: "a segment removed past the retention still counts its bytes (D2531)",
        file: "src/db/backup/history/held.rs",
        original: "archive_bytes.saturating_sub(before);",
        replacement: "archive_bytes;",
        integration: &[HELD],
        unit: &["db::backup::history::held::tests::backups_count_once_completed_and_segments_until_removed"],
    },
    Mutation {
        name: "retained-append-not-folded",
        package: Package::Core,
        breaks: "an entry appended to the history is not folded in, so the counts lag it until the database opens again (D2531)",
        file: "src/db/backup/history.rs",
        original: "            h.held.add(&entry);\n",
        replacement: "",
        integration: &[HELD],
        unit: &[],
    },
    Mutation {
        name: "retained-store-not-recounted",
        package: Package::Core,
        breaks: "a checkpoint kept leaves the store's count as it was (D2532)",
        file: "src/disk/store/versions.rs",
        original: "            let _ = history.recount(&self.shared, &space);\n",
        replacement: "",
        integration: &["store::history::a_store_counts_each_checkpoint_kept_as_it_is_taken"],
        unit: &[],
    },
    Mutation {
        name: "retained-present-versions-counted",
        package: Package::Core,
        breaks: "a page version the newest checkpoint still reads counts as history (D2532)",
        file: "src/disk/store/history.rs",
        original: " && !is_live(shared, (&now, &space.name), object)?",
        replacement: "",
        integration: &["store::history::a_store_counts_the_checkpoints_it_keeps_and_lets_go"],
        unit: &[],
    },
];
