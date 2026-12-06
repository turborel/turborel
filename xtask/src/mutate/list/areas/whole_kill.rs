//! The mutations of a group killed whole and started again (RULES.md
//! R-TEST-9, D3800 to D3806, D4040). A retention behind where a journal
//! begins moves it back; an install of a state whose records begin before
//! the journal is told from the state's position, or one whose records end
//! before it is taken; a primary whose database holds less fails its
//! driver, is never asked to serve again, or takes no install. A fetch
//! asked again finds no checkpoint taken for it. A database whose log was
//! lost is made anew over its files, answers reads, is promoted, or is not
//! made anew for the group's whole log. A checkpoint's capture is the
//! files' after a crash whatever its image, or never, or committed before
//! its image is recorded, or its commit is let go undecided, or a database
//! opens its files told no image, or an image not recorded is never
//! recorded after.

use super::super::{Mutation, Package};

/// The driver's part in a state transfer.
const DRIVER: &str = "replication/src/driver/transfer.rs";
/// The driver's window of the log.
const HELD: &str = "replication/src/driver/held.rs";
/// The tests of installs.
const INSTALLING: &str = "installing::a_state_whose_records_begin_before_the_journal_is_installed_from_where_it_begins";
/// The test of a primary waiting to serve.
const WAITING: &str = "installing::a_primary_whose_database_holds_less_serves_once_it_takes_the_state";
/// The test of a crash in a checkpoint, before and after its image.
const AHEAD: &str = "followed_history::ahead::a_following_database_whose_checkpoint_a_crash_cut_replays_every_commit";
/// The test of a batch prepared, after a crash.
const PREPARED: &str = "disk::shadow::tests::prepared::a_prepared_batch_is_the_files_only_once_its_image_is_recorded";
/// The test of a database whose log was lost keeping its files.
const KEPT: &str = "installing::lost::a_database_whose_log_was_lost_keeps_its_files_and_takes_the_state";

/// Each mechanism taken away, which its test must then fail.
pub const WHOLE_KILL: [Mutation; 18] = [
    Mutation {
        name: "stale-retention-moves-back",
        package: Package::Replication,
        breaks: "a journal opened again moves back to a retention written before its last, so its records are misplaced and it cannot be opened",
        file: "replication/src/journal.rs",
        original: "    if through > recovered.first.0 {",
        replacement: "    if through != recovered.first.0 {",
        integration: &["retention::a_journal_opened_again_holds_what_its_last_retention_kept"],
        unit: &[],
    },
    Mutation {
        name: "state-told-from-its-position",
        package: Package::Replication,
        breaks: "a state whose records begin before the journal is told from its own position, before the window, so the consensus lets its log go",
        file: DRIVER,
        original: "            let after = Lsn(holds.0.max(first.0));",
        replacement: "            let after = holds;",
        integration: &[INSTALLING],
        unit: &[],
    },
    Mutation {
        name: "gap-taken",
        package: Package::Replication,
        breaks: "a state whose records end before the journal begins is taken, so the database lacks the records between",
        file: DRIVER,
        original: "            if early > records.len() {",
        replacement: "            if early == usize::MAX {",
        integration: &[INSTALLING],
        unit: &[],
    },
    Mutation {
        name: "waiting-primary-fails",
        package: Package::Replication,
        breaks: "a primary whose database holds less than the log it took over fails its driver, so the group never serves",
        file: "replication/src/driver/effects.rs",
        original: "                core.owed = Some(view);\n                return Ok(());",
        replacement: "                core.owed = Some(view);\n                return Err(misuse(\"waits\"));",
        integration: &[WAITING],
        unit: &[],
    },
    Mutation {
        name: "owed-never-asked",
        package: Package::Replication,
        breaks: "a promotion that waited is never asked again once the database holds the log, so the primary never serves",
        file: HELD,
        original: "            self.pending.push_back(Effect::Serve(view));",
        replacement: "            drop(view);",
        integration: &[WAITING],
        unit: &[],
    },
    Mutation {
        name: "waiting-primary-takes-no-install",
        package: Package::Replication,
        breaks: "a primary not yet promoted lets the state it fetched go, so its database never holds the log it took over",
        file: DRIVER,
        original: "            if core.promoted || core.retired {",
        replacement: "            if core.serving.is_some() || core.retired {",
        integration: &[WAITING],
        unit: &[],
    },
    Mutation {
        name: "fetch-again-no-checkpoint",
        package: Package::Replication,
        breaks: "a fetcher that refused a state as before asks no checkpoint, so it is served the old checkpoint's again and never catches up in a quiet group",
        file: DRIVER,
        original: "        if matches!(refused, StateRefusal::Before { .. }) {\n",
        replacement: "        if matches!(refused, StateRefusal::Before { .. }) && from.0 == u32::MAX {\n",
        integration: &["installing::lost::a_state_refused_before_the_journal_is_served_again_from_a_checkpoint_taken"],
        unit: &[],
    },
    Mutation {
        name: "lost-log-made-anew",
        package: Package::Replication,
        breaks: "a database whose log was lost is made anew over its files as it opens, which are gone and answer reads empty",
        file: "src/db/standby/reopen.rs",
        original: "            return self.await_state(fs, dir, options, &lost);",
        replacement: "            super::import::clear_state_files(&**fs, dir, Some(&lost.database))?;",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "awaiting-reads-served",
        package: Package::Replication,
        breaks: "a database awaiting its group's state answers reads, of nothing",
        file: "src/db/running.rs",
        original: "            Some(held @ (crate::txn::Held::Retired | crate::txn::Held::Awaiting)) => Err(held.refusal()),",
        replacement: "            Some(held @ crate::txn::Held::Retired) => Err(held.refusal()),\n            Some(crate::txn::Held::Awaiting) => Ok(st),",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "awaiting-primary-promoted",
        package: Package::Replication,
        breaks: "a primary whose database awaits its group's state is promoted, as a group of one's is at once, and fails its driver",
        file: "replication/src/driver/effects.rs",
        original: "            if core.holds != core.op() || awaits {",
        replacement: "            if core.holds != core.op() || (awaits && view == u64::MAX) {",
        integration: &["installing::lost::a_primary_whose_log_was_lost_never_serves_an_empty_database"],
        unit: &[],
    },
    Mutation {
        name: "awaiting-not-made-anew-for-the-log",
        package: Package::Replication,
        breaks: "a database awaiting its group's state given the whole log refuses it, so its replica fails",
        file: "src/db/standby.rs",
        original: "        self.take_whole_log()?;\n",
        replacement: "",
        integration: &["installing::lost::a_database_whose_log_was_lost_is_made_anew_for_the_whole_log"],
        unit: &[],
    },
    Mutation {
        name: "prepared-batch-always-the-files",
        package: Package::Core,
        breaks: "a batch prepared for a checkpoint whose image a crash kept from being recorded is the file's as it opens, so the tables are ahead of their image",
        file: "src/disk/shadow/side.rs",
        original: "            Ended::Prepared(through) => decided.is_some_and(|d| through <= d),",
        replacement: "            Ended::Prepared(_) => true,",
        integration: &[AHEAD],
        unit: &[PREPARED],
    },
    Mutation {
        name: "prepared-batch-never-the-files",
        package: Package::Core,
        breaks: "a batch prepared for a checkpoint whose image was recorded is thrown away as the file opens, so the tables are behind their image",
        file: "src/disk/shadow/side.rs",
        original: "            Ended::Prepared(through) => decided.is_some_and(|d| through <= d),",
        replacement: "            Ended::Prepared(_) => false,",
        integration: &[AHEAD],
        unit: &[PREPARED],
    },
    Mutation {
        name: "capture-committed-before-its-image",
        package: Package::Core,
        breaks: "the row store commits its capture before the checkpoint's image is recorded, so a crash between leaves the tables ahead of their image",
        file: "src/engine/rows/engine.rs",
        original: "            shadows.prepare_sealed(sealed)?;",
        replacement: "            shadows.prepare_sealed(sealed)?;\n            shadows.decide(sealed);\n            shadows.commit_sealed()?;",
        integration: &[AHEAD],
        unit: &[],
    },
    Mutation {
        name: "undecided-batch-committed",
        package: Package::Core,
        breaks: "a batch prepared and not decided is committed by the next seal or commit, so a failed image leaves the files ahead of it",
        file: "src/disk/shadow.rs",
        original: "            Some(through) if lock_builtin(&self.decided).is_none_or(|d| d < through) => Err(SqlError::new(",
        replacement: "            Some(through) if through == u64::MAX => Err(SqlError::new(",
        integration: &[],
        unit: &["disk::shadow::tests::prepared::a_prepared_batch_waits_for_its_image"],
    },
    Mutation {
        name: "files-opened-undecided",
        package: Package::Core,
        breaks: "a database opens its data file told no image, so a capture prepared and decided before a crash is thrown away and the tables are behind their image",
        file: "src/db/files.rs",
        original: "            self.shadows.decide(through);",
        replacement: "            let _ = through;",
        integration: &[AHEAD],
        unit: &[],
    },
    Mutation {
        name: "unrecorded-image-forgotten",
        package: Package::Core,
        breaks: "an image a checkpoint could not record is never recorded after, so its capture is never committed and every later checkpoint fails",
        file: "src/db/checkpoint/imaged.rs",
        original: "        unrecorded.map_or(Ok(()), |image| self.decided(files, image).map(|_| ()))",
        replacement: "        unrecorded.map_or(Ok(()), |_| Ok(()))",
        integration: &["checkpoints::a_failed_checkpoint_keeps_its_count"],
        unit: &[],
    },
    Mutation {
        name: "batch-owed-from-the-prepare",
        package: Package::Core,
        breaks: "a batch sealed for a checkpoint that failed before its prepare is committed by the next, so the files are ahead of the image before",
        file: "src/disk/shadow.rs",
        original: "        *lock_builtin(&self.prepared) = Some(through);",
        replacement: "        let _ = through;",
        integration: &["checkpoints::part_way::a_checkpoint_failing_part_way_loses_nothing"],
        unit: &[],
    },
];
