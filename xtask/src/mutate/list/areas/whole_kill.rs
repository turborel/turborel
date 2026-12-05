//! The mutations of a group killed whole and started again (RULES.md
//! R-TEST-9, D3800 to D3804). A retention behind where a journal begins
//! moves it back; an install of a state whose records begin before the
//! journal is told from the state's position, or one whose records end
//! before it is taken; a primary whose database holds less fails its
//! driver, is never asked to serve again, or takes no install.

use super::super::{Mutation, Package};

/// The driver's part in a state transfer.
const DRIVER: &str = "replication/src/driver/transfer.rs";
/// The driver's window of the log.
const HELD: &str = "replication/src/driver/held.rs";
/// The tests of installs.
const INSTALLING: &str = "installing::a_state_whose_records_begin_before_the_journal_is_installed_from_where_it_begins";
/// The test of a primary waiting to serve.
const WAITING: &str = "installing::a_primary_whose_database_holds_less_serves_once_it_takes_the_state";

/// Each mechanism taken away, which its test must then fail.
pub const WHOLE_KILL: [Mutation; 6] = [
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
];
