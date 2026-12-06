//! The mutations of what a node grows on its own held within
//! STORAGE.MAX_BYTES (R-TEST-9, RULES.md D3420 to D3424, D3926). Of the
//! core, the checkpoint owed under the limit, retention's bound, a spill file's and
//! a staged file's writes admitted and counted, and what a killed process
//! left cleared at open. Of replication, the bound retention keeps told
//! and a fetch refused room left to wait.

use super::super::{Mutation, Package};

/// Checkpoints owed and scratch writes admitted.
const SCRATCH: &str = "src/files/room/scratch.rs";
/// The core's test of a checkpoint due.
const DUE: &str = "storage_bounds::a_checkpoint_comes_due_as_the_log_takes_the_room_left";
/// The core's test of a query's spill refused.
const SPILL: &str = "storage_bounds::a_spill_past_the_limit_is_refused";
/// The core's test of a recovery's spill refused.
const RECOVERY: &str = "storage_bounds::a_recovery_that_cannot_spill_within_the_limit_is_refused";
/// The core's test of staged files counted.
const STAGED: &str = "storage_bounds::staged_files_count_as_written_and_stay_within_the_limit";
/// The core's test of files left cleared.
const LEFT: &str = "storage_bounds::files_a_killed_process_left_are_removed_as_the_next_opens";

/// Each mechanism taken away, which its test must then fail.
pub const STORAGE_BOUNDS: [Mutation; 12] = [
    Mutation {
        name: "storage-checkpoint-never-owed",
        package: Package::Core,
        breaks: "a checkpoint comes due only at CHECKPOINT.AFTER_BYTES, so the log grows past the limit (RULES.md D3420)",
        file: "src/db/checkpoint/due.rs",
        original: "let owed = current.files.checkpoint_owed(logged);",
        replacement: "let owed = current.files.checkpoint_owed(u64::MIN) && logged == u64::MAX;",
        integration: &[DUE],
        unit: &[],
    },
    Mutation {
        name: "storage-checkpoint-side-files-once",
        package: Package::Core,
        breaks: "the side files count once toward a checkpoint owed, not as the reserve counts them (RULES.md D3420)",
        file: SCRATCH,
        original: ".saturating_mul(STAGED_COPIES.saturating_add(1));",
        replacement: ".saturating_mul(1);",
        integration: &[],
        unit: &["files::room::scratch::tests::a_checkpoint_is_owed_once_what_it_gives_back_reaches_the_room_left"],
    },
    Mutation {
        name: "storage-checkpoint-owed-giving-nothing",
        package: Package::Core,
        breaks: "a checkpoint is owed though it would give nothing back, once no room is free (RULES.md D3926)",
        file: SCRATCH,
        original: "given > 0 && given >= space.free()",
        replacement: "given >= space.free()",
        integration: &[],
        unit: &["files::room::scratch::tests::a_checkpoint_is_owed_once_what_it_gives_back_reaches_the_room_left"],
    },
    Mutation {
        name: "storage-checkpoint-owed-past-the-room",
        package: Package::Core,
        breaks: "a checkpoint is owed only once what it gives back passes the room left, not as it reaches it (RULES.md D3926)",
        file: SCRATCH,
        original: "given > 0 && given >= space.free()",
        replacement: "given > 0 && given > space.free()",
        integration: &[],
        unit: &["files::room::scratch::tests::a_checkpoint_is_owed_once_what_it_gives_back_reaches_the_room_left"],
    },
    Mutation {
        name: "storage-retention-unbounded",
        package: Package::Core,
        breaks: "retention keeps all REPLICATION.RETAIN_BYTES asks, whatever room the limit leaves (RULES.md D3421, D3926)",
        file: "src/files/room.rs",
        original: "asked.min(self.free())",
        replacement: "asked.max(self.free())",
        integration: &[],
        unit: &["files::room::scratch::tests::retention_keeps_no_more_than_the_room_left_free"],
    },
    Mutation {
        name: "storage-retention-untold",
        package: Package::Replication,
        breaks: "retention held to the room left tells no one (RULES.md D3421)",
        file: "replication/src/driver/room.rs",
        original: "bites.map(|held| StorageBound::Retained { kept: held, asked, max: own.max })",
        replacement: "bites.and(None)",
        integration: &["storage_bounds::retention_keeps_the_room_left_free_and_says_so"],
        unit: &[],
    },
    Mutation {
        name: "storage-spill-unadmitted",
        package: Package::Core,
        breaks: "a spill file grows unasked, past the limit, in a query or a recovery (RULES.md D3422)",
        file: "src/files.rs",
        original: "        self.handle.admitted(&end)?;\n",
        replacement: "",
        integration: &[SPILL, RECOVERY],
        unit: &["files::room::scratch::tests::a_spill_file_grows_only_as_the_room_admits"],
    },
    Mutation {
        name: "storage-staged-copy-unadmitted",
        package: Package::Core,
        breaks: "a staged write is admitted without the install's copy of what is staged (RULES.md D3423)",
        file: SCRATCH,
        original: "{ grows.saturating_add(copied()) } else { grows }",
        replacement: "{ grows } else { grows }",
        integration: &[STAGED],
        unit: &["files::room::scratch::tests::staged_files_are_counted_as_written_and_admitted_with_their_copy"],
    },
    Mutation {
        name: "storage-staged-uncounted",
        package: Package::Core,
        breaks: "a staged file's bytes are not counted as written, only at the next open (RULES.md D3423)",
        file: "src/files/room/staged.rs",
        original: "        self.registry.meter.outside(&self.path, now);\n",
        replacement: "        let _ = now;\n",
        integration: &[STAGED],
        unit: &["files::room::scratch::tests::staged_files_are_counted_as_written_and_admitted_with_their_copy"],
    },
    Mutation {
        name: "storage-transfer-room-fails",
        package: Package::Replication,
        breaks: "a fetch by page differences refused room fails, halting the driver, rather than waiting (RULES.md D3423)",
        file: "replication/src/transfer/pages.rs",
        original: "            if !refused_for_room(&e) {",
        replacement: "            if refused_for_room(&e) || e.code != turborel::error::Code::Resources {",
        integration: &["storage_bounds::a_transfer_refused_room_lets_its_staging_go_and_waits"],
        unit: &[],
    },
    Mutation {
        name: "storage-transfer-room-no-wait",
        package: Package::Replication,
        breaks: "a whole-files fetch refused room asks again at once, as for an answer lost (RULES.md D3423)",
        file: "replication/src/transfer.rs",
        original: "            self.waited = (0, ROOM_WAIT_TICKS);",
        replacement: "            self.waited = (0, ASK_AGAIN_TICKS.min(ROOM_WAIT_TICKS));",
        integration: &["storage_bounds::a_transfer_refused_room_lets_its_staging_go_and_waits"],
        unit: &[],
    },
    Mutation {
        name: "storage-left-files-kept",
        package: Package::Core,
        breaks: "only spill files are removed at open, so a file of `tmp/` or `transfer/` a killed process left takes room (RULES.md D3424)",
        file: "src/spill.rs",
        original: "    for path in fs.read_dir(dir)? {\n        if fs.read_dir",
        replacement: "    for path in fs.read_dir(dir)?.into_iter().filter(|p| p.extension().is_some_and(|e| e == \"spill\")) {\n        if fs.read_dir",
        integration: &[LEFT],
        unit: &[],
    },
];
