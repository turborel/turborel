//! The mutations of each table's counts of what is done to it (RULES.md
//! R-TEST-9, D2680 to D2683). Its rows updated and deleted are counted as
//! they are written, its scans' rows as each scan ends, a scan split into
//! morsels once, and a column store's groups read, passed over and frozen.
//! The view sums a partitioned table's partitions and asks for no
//! statistics. A table made again counts from 0, one renamed keeps its
//! counts, and ALTER TABLE's copy of its rows counts none. A table made
//! tells when its counts began (RULES.md D2550).

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const TABLE_ACTIVITY: [Mutation; 12] = [
    Mutation {
        name: "activity-updates-uncounted",
        package: Package::Core,
        breaks: "a row updated is not counted as the table's (RULES.md D2681)",
        file: "src/txn/write.rs",
        original: "        writing.counted(Wrote::one_updated);",
        replacement: "        writing.counted(|_| ());",
        integration: &["table_activity::counting::an_update_only_workload_shows_in_rows_updated"],
        unit: &[],
    },
    Mutation {
        name: "activity-deletes-uncounted",
        package: Package::Core,
        breaks: "a row deleted is not counted as the table's (RULES.md D2681)",
        file: "src/txn/write.rs",
        original: "        writing.counted(Wrote::one_deleted);",
        replacement: "        writing.counted(|_| ());",
        integration: &["table_activity::counting::writes_undone_stay_counted"],
        unit: &[],
    },
    Mutation {
        name: "activity-rows-read-dropped",
        package: Package::Core,
        breaks: "a scan adds its scan to the table's counts and none of the rows it read (RULES.md D2681)",
        file: "src/txn/stop.rs",
        original: "            lock.activity.scanned(std::mem::take(scans), read);",
        replacement: "            lock.activity.scanned(std::mem::take(scans), 0);",
        integration: &["table_activity::counting::two_reads_a_second_apart_show_that_seconds_work_per_table"],
        unit: &[],
    },
    Mutation {
        name: "activity-scan-per-morsel",
        package: Package::Core,
        breaks: "a scan split into morsels counts a scan of each morsel, not one (RULES.md D2681)",
        file: "src/exec/parallel/tallied.rs",
        original: "        let first = if self.begun.load(Ordering::Relaxed) { false } else { !self.begun.swap(true, Ordering::Relaxed) };",
        replacement: "        let first = !self.begun.swap(true, Ordering::Relaxed) || self.begun.load(Ordering::Relaxed);",
        integration: &["table_activity::counting::a_parallel_scan_counts_once_with_every_row"],
        unit: &[],
    },
    Mutation {
        name: "activity-partitions-first-only",
        package: Package::Core,
        breaks: "a partitioned table's row shows its first partition's counts, not their sum (RULES.md D2680)",
        file: "src/system/activity.rs",
        original: "    for leaf in leaves {",
        replacement: "    for leaf in leaves.iter().take(1) {",
        integration: &["table_activity::lasting::a_partitioned_tables_counts_sum_its_partitions"],
        unit: &[],
    },
    Mutation {
        name: "activity-asks-statistics",
        package: Package::Core,
        breaks: "reading TABLE_ACTIVITY asks for each table's statistics, which the maintenance then gathers (RULES.md D2680)",
        file: "src/system/activity.rs",
        original: "    for leaf in leaves {",
        replacement: "    for leaf in leaves {\n        let _ = seen.state.statistics(leaf);",
        integration: &["table_activity::shown::reading_the_counts_gathers_no_statistics"],
        unit: &[],
    },
    Mutation {
        name: "activity-made-again-kept",
        package: Package::Core,
        breaks: "a table dropped and made again under its name shows the counts of the one dropped (RULES.md D2683)",
        file: "src/db/schema.rs",
        original: "        lock.activity.restart();",
        replacement: "        let _ = &lock.activity;",
        integration: &["table_activity::lasting::a_table_made_again_counts_from_zero_and_one_renamed_keeps_its_counts"],
        unit: &[],
    },
    Mutation {
        name: "activity-rename-forgets",
        package: Package::Core,
        breaks: "a table renamed shows the counts of its new name's lock, not its own (RULES.md D2683)",
        file: "src/db/alter/renamed.rs",
        original: "            lock.activity.carry(&old.activity);",
        replacement: "            let _ = (&lock.activity, &old.activity);",
        integration: &["table_activity::lasting::a_table_made_again_counts_from_zero_and_one_renamed_keeps_its_counts"],
        unit: &[],
    },
    Mutation {
        name: "activity-alter-copy-counted",
        package: Package::Core,
        breaks: "the rows ALTER TABLE copies into new storage are counted as inserted (RULES.md D2683)",
        file: "src/db/ddl/copied.rs",
        original: "        lock.activity.begin_at(counts);",
        replacement: "        let _ = (&lock.activity, counts);",
        integration: &["table_activity::lasting::counts_last_through_idle_time_and_alter_table"],
        unit: &[],
    },
    Mutation {
        name: "groups-frozen-uncounted",
        package: Package::Core,
        breaks: "the rows a column store freezes into groups are not counted (RULES.md D2682)",
        file: "src/engine/rows/frozen/freeze.rs",
        original: "        self.frozen.tallies.froze(rows);",
        replacement: "        let _ = (&self.frozen.tallies, rows);",
        integration: &["table_activity::shown::a_column_store_counts_its_groups"],
        unit: &[],
    },
    Mutation {
        name: "groups-read-as-skipped",
        package: Package::Core,
        breaks: "a group a scan reads is counted as passed over, and one passed over as read (RULES.md D2682)",
        file: "src/engine/rows/frozen/tallies.rs",
        original: "        let count = if read { &mut self.read } else { &mut self.skipped };",
        replacement: "        let count = if read { &mut self.skipped } else { &mut self.read };",
        integration: &["table_activity::shown::a_column_store_counts_its_groups"],
        unit: &["engine::rows::frozen::tallies::tests::a_scans_groups_are_counted_once_as_it_is_dropped"],
    },
    Mutation {
        name: "activity-made-keeps-its-time",
        package: Package::Core,
        breaks: "a table made again tells when the counts of the table of its name dropped began (RULES.md D2550)",
        file: "src/txn/locks/activity.rs",
        original: "        self.restart();\n        self.begun.store(now, Ordering::Relaxed);",
        replacement: "        self.restart();",
        integration: &["table_activity::lasting::a_tables_counts_tell_when_they_began"],
        unit: &["txn::locks::activity::tests::a_tables_counts_tell_when_they_began"],
    },
];
