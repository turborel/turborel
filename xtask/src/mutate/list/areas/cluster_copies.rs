//! The mutations of copies of a range and each range's keep (RULES.md
//! R-TEST-9, D3730 to D3739). A copy handed to the page node, marked until
//! whole, undone when cut short, served its parents' objects, a parent
//! dropped before its copies, a restore point found in the log, a range's
//! own keep, its floor, its bytes shown, the compute node's history, the
//! keeps checked and a copy kept in its parent's store, each broken.

use super::super::{Mutation, Package};

/// The test of copies of a range as of each kind of point.
const COPIED: &str = "cluster::tests::copied::a_range_is_copied_as_a_range_as_of_each_kind_of_point";
/// The test of a copy cut short.
const CUT: &str = "cluster::tests::copied::a_copy_cut_short_is_undone_and_made_again";
/// The test of each range's keep honoured by its sweep.
const KEPT: &str = "cluster::tests::copied::a_sweep_keeps_each_ranges_checkpoints_for_its_own_keep";

/// The test of ranges kept together in one store.
const TOGETHER: &str = "cluster::stores::tests::ranges_are_together_only_in_one_store";

/// Each mechanism of a range's copies and keeps taken away, which its
/// tests must then fail.
pub const CLUSTER_COPIES: [Mutation; 12] = [
    Mutation {
        name: "copies-not-handed",
        package: Package::Server,
        breaks: "a copy named as a range is refused on the compute node as any other is",
        file: "server/src/cluster/pages_target.rs",
        original: "        let to = copied_range(copy).filter(|to| *to != self.range)?;",
        replacement: "        let to = copied_range(copy).filter(|_| false)?;",
        integration: &[],
        unit: &[COPIED],
    },
    Mutation {
        name: "copies-unmarked",
        package: Package::Server,
        breaks: "a copy's space is not marked as it is made, so one cut short is opened",
        file: "server/src/cluster/pages/copied.rs",
        original: "        versions.begin_restore(&path)?;\n",
        replacement: "        let _ = &versions;\n",
        integration: &[],
        unit: &[CUT],
    },
    Mutation {
        name: "copies-cut-kept",
        package: Package::Server,
        breaks: "a copy cut short is never undone, so the range is there already when asked again",
        file: "server/src/cluster/pages/copied.rs",
        original: "        if versions.restoring(&path)? {",
        replacement: "        if versions.restoring(&path)? && path.as_os_str().is_empty() {",
        integration: &[],
        unit: &[CUT],
    },
    Mutation {
        name: "copies-ancestors-unserved",
        package: Package::Server,
        breaks: "a page node serves a range the objects of its own space alone, so a copy reads none of its parent's",
        file: "server/src/cluster/pages/serve.rs",
        original: "    open.spaces.iter().any(|space|",
        replacement: "    open.spaces.iter().take(1).any(|space|",
        integration: &[],
        unit: &[COPIED],
    },
    Mutation {
        name: "copies-parent-dropped",
        package: Package::Server,
        breaks: "a range is dropped while copies share its checkpoint",
        file: "server/src/cluster/pages/live.rs",
        original: "            if let Some((copy, _)) = copies.first() {",
        replacement: "            if let Some((copy, _)) = copies.first().filter(|_| false) {",
        integration: &[],
        unit: &[COPIED],
    },
    Mutation {
        name: "copies-point-unfound",
        package: Package::Server,
        breaks: "a restore point no kept checkpoint names is not looked for in the log, so a copy as of it is refused",
        file: "src/db/backup/copies.rs",
        original: "                None => self.point_in_log(kept, name)?,",
        replacement: "                None => None,",
        integration: &[],
        unit: &[COPIED],
    },
    Mutation {
        name: "keeps-ignored",
        package: Package::Server,
        breaks: "every range keeps its checkpoints for CLUSTER.KEEP_SECONDS, whatever its own keep",
        file: "server/src/cluster/pages.rs",
        original: "        own.unwrap_or(self.config.keep_seconds)",
        replacement: "        own.map_or(self.config.keep_seconds, |_| self.config.keep_seconds)",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "keeps-floor-whole",
        package: Package::Server,
        breaks: "a range's floor is held by every checkpoint kept, a copy's among them",
        file: "server/src/cluster/pages/copied.rs",
        original: "    held.iter().filter(|k| k.taken >= since)",
        replacement: "    held.iter().filter(|k| k.taken >= since.min(0))",
        integration: &[],
        unit: &["cluster::tests::copied::a_floor_passes_checkpoints_kept_only_for_copies", KEPT],
    },
    Mutation {
        name: "keeps-history-unshown",
        package: Package::Server,
        breaks: "CLUSTER_RANGES never shows a range's history's bytes",
        file: "server/src/cluster/pages/shown.rs",
        original: "        HistoryCount::Counted(h) => Some(h.checkpoint_bytes.saturating_add(h.version_bytes)),",
        replacement: "        HistoryCount::Counted(_) => None,",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "keeps-compute-history",
        package: Package::Server,
        breaks: "a compute node's store counts the range's history as its own, a zero it does not keep",
        file: "server/src/cluster/pages_target.rs",
        original: "        // (RULES.md D3736).\n        false\n",
        replacement: "        // (RULES.md D3736).\n        true\n",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "keeps-named-twice",
        package: Package::Server,
        breaks: "a range named twice by CLUSTER.RANGE_KEEP_SECONDS takes the last",
        file: "server/src/cluster.rs",
        original: "        if keeps.insert(range, seconds).is_some() {",
        replacement: "        if keeps.insert(range, seconds).is_some() && range == 0 {",
        integration: &[],
        unit: &["cluster::tests::each_ranges_keep_is_what_the_setting_says"],
    },
    Mutation {
        name: "copies-across-stores",
        package: Package::Server,
        breaks: "two ranges in different stores count as kept together, so a copy reads another owner's store",
        file: "server/src/cluster/stores.rs",
        original: "        Ok(kept(a) == kept(b))",
        replacement: "        Ok(kept(a) == kept(b) || a != b)",
        integration: &[],
        unit: &[TOGETHER],
    },
];
