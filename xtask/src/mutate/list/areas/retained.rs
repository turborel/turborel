//! Mutations of the bytes a database keeps of its history, as
//! INFORMATION_SCHEMA.RETAINED_HISTORY shows them (RULES.md R-TEST-9,
//! D2530 to D2533), each breaking one mechanism.

use super::super::{Mutation, Package};

/// The test of the archive's and the backups' counts.
const HELD: &str = "backups::held::the_archive_and_backups_are_counted_as_a_walk_finds";

/// The test of the store's count, as checkpoints are kept and let go and
/// after openings.
const STORE: &str = "store::history::a_store_counts_the_checkpoints_it_keeps_and_lets_go";

/// Each mechanism of the count broken alone, and the tests that fail.
pub const RETAINED: [Mutation; 10] = [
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
        original: "        super::history::swept(&self.shared, &space, sweep(&self.shared, &space))?;",
        replacement: "        sweep(&self.shared, &space)?;",
        integration: &["store::history::a_store_counts_each_checkpoint_kept_as_it_is_taken"],
        unit: &[],
    },
    Mutation {
        name: "retained-present-versions-counted",
        package: Package::Core,
        breaks: "a page version the newest checkpoint still reads counts as history (D2532)",
        file: "src/disk/store/history.rs",
        original: "            && !is_live(shared, (now, &space.name), object)?",
        replacement: "            && !is_live(shared, (now, &space.name), object).is_err()",
        integration: &[STORE],
        unit: &[],
    },
    Mutation {
        name: "retained-reader-walks",
        package: Package::Core,
        breaks: "a reader of the count walks the store itself when none is made, so it waits on a walk (D2533)",
        file: "src/disk/store/versions.rs",
        original: "        Ok(lock(&space.history)?.read())",
        replacement: "        let _ = super::history::walk(&self.shared, &space);\n        Ok(lock(&space.history)?.read())",
        integration: &[STORE],
        unit: &[],
    },
    Mutation {
        name: "retained-no-walk-at-open",
        package: Package::Core,
        breaks: "an opening asks for no walk, so a store's count stays not counted until a checkpoint (D2533)",
        file: "src/db/background.rs",
        original: "            self.background().jobs.request(self.background().history, self, self.job_policy());\n",
        replacement: "",
        integration: &[STORE],
        unit: &[],
    },
    Mutation {
        name: "retained-uncounted-shown-counted",
        package: Package::Core,
        breaks: "COUNTED says YES of a store whose walk has not ended (D2533)",
        file: "src/system/retained.rs",
        original: "row.push(yes(count != HistoryCount::Uncounted));",
        replacement: "row.push(yes(true));",
        integration: &[STORE],
        unit: &[],
    },
    Mutation {
        name: "retained-walk-not-superseded",
        package: Package::Core,
        breaks: "a walk under way as a checkpoint's sweep counts keeps its own older count over the sweep's (D2533)",
        file: "src/disk/store/history.rs",
        original: "        Some(made) if history.made != made || history.bytes.is_some() => return Ok(()),",
        replacement: "        Some(_) if false => return Ok(()),",
        integration: &["store::history::a_checkpoint_during_the_walk_supersedes_it"],
        unit: &[],
    },
];
