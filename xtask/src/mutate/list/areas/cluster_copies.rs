//! The mutations of copies of a range and each range's keep (RULES.md
//! R-TEST-9, D3730 to D3739). A copy handed to the page node, marked until
//! whole, undone when cut short, served its parents' objects, a parent
//! dropped before its copies, a restore point found in the log, a range's
//! own keep, its floor, its bytes shown, the compute node's history, the
//! keeps checked and a copy kept in its parent's store, each broken. Then
//! a copy taken CLOSED of a certificate binding the range copied alone, its
//! new range checked free and its group made and dropped only as its own
//! (RULES.md D4080, D4081), a copy refused as a range being dropped, and a
//! copy made only while its page node owns it (RULES.md D4082), each
//! broken.

use super::super::{Mutation, Package};

/// The test of copies of a range as of each kind of point.
const COPIED: &str = "cluster::tests::copied::a_range_is_copied_as_a_range_as_of_each_kind_of_point";
/// The test of a copy cut short.
const CUT: &str = "cluster::tests::copied::a_copy_cut_short_is_undone_and_made_again";
/// The test of each range's keep honoured by its sweep.
const KEPT: &str = "cluster::tests::copied::a_sweep_keeps_each_ranges_checkpoints_for_its_own_keep";

/// The unit test of what the hub takes of a copy CLOSED.
const DERIVED: &str = "cluster::roles::tests::closed_a_copy_is_taken_of_a_certificate_binding_the_range_copied";
/// The test of a copy CLOSED by a writer bound to its own range alone.
const CLOSED_COPY: &str = "cluster::tests::derived::closed_a_writer_bound_to_its_range_alone_copies_it_as_a_range";
/// The test of a copy losing its range to another.
const RACED: &str = "cluster::tests::derived::a_copy_that_loses_its_range_to_another_leaves_the_others";

/// The test of page nodes sharing a store.
const SHARED: &str = "cluster::tests::shared::page_nodes_sharing_a_store_undo_only_their_own_copies";

/// The test of ranges kept together in one store.
const TOGETHER: &str = "cluster::stores::tests::ranges_are_together_only_in_one_store";

/// Each mechanism of a range's copies and keeps taken away, which its
/// tests must then fail.
pub const CLUSTER_COPIES: [Mutation; 24] = [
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
    Mutation {
        name: "derived-copies-open",
        package: Package::Server,
        breaks: "an OPEN node takes a copy of a certificate binding the range copied alone, which OPEN binds both",
        file: "server/src/cluster/roles.rs",
        original: "        self.closed.then_some((*group, *to))",
        replacement: "        Some((*group, *to))",
        integration: &[],
        unit: &[DERIVED],
    },
    Mutation {
        name: "derived-copies-never",
        package: Package::Server,
        breaks: "a CLOSED node takes a copy only of a certificate binding the new range too, so each copy restarts its writer",
        file: "server/src/cluster/roles.rs",
        original: "        self.closed.then_some((*group, *to))",
        replacement: "        self.closed.then_some((*group, *to)).filter(|_| false)",
        integration: &[],
        unit: &[DERIVED, CLOSED_COPY],
    },
    Mutation {
        name: "derived-copies-source-unbound",
        package: Package::Server,
        breaks: "a CLOSED node takes a copy of a range the asker's certificate does not bind",
        file: "server/src/cluster/roles.rs",
        original: "            return self.refused((what, askers), source).or_else(",
        replacement: "            return self.role_refused(what, askers).or_else(",
        integration: &[],
        unit: &[DERIVED, CLOSED_COPY],
    },
    Mutation {
        name: "derived-copies-own-unbound",
        package: Package::Server,
        breaks: "a CLOSED node makes a copy as a range its own certificate does not bind",
        file: "server/src/cluster/roles.rs",
        original: ".or_else(|| self.bindings.own_refused(made));",
        replacement: ".or_else(|| self.bindings.own_refused(source));",
        integration: &[],
        unit: &[DERIVED],
    },
    Mutation {
        name: "derived-copies-named-taken",
        package: Package::Server,
        breaks: "a copy is made as a range the page node's CLUSTER.RANGES names and it has not taken on yet",
        file: "server/src/cluster/pages/copied.rs",
        original: "        if named.contains(&to) {",
        replacement: "        if named.contains(&to) && to == 0 {",
        integration: &[],
        unit: &[RACED],
    },
    Mutation {
        name: "derived-copies-group-raced",
        package: Package::Server,
        breaks: "a copy claims a group another made since the copy was readied",
        file: "server/src/cluster/pages/copied.rs",
        original: "        if client.statuses().values().any(|s| s.as_ref().is_ok_and(|s| s.known)) {",
        replacement: "        if client.statuses().values().any(|s| s.as_ref().is_ok_and(|s| s.known)) && to == 0 {",
        integration: &[],
        unit: &[RACED],
    },
    Mutation {
        name: "derived-copies-loser-drops",
        package: Package::Server,
        breaks: "a copy that fails drops the group of its range though another took its first claim",
        file: "server/src/cluster/pages/copied.rs",
        original: "                let _ = if first.get() {",
        replacement: "                let _ = if first.get() || to > 0 {",
        integration: &[],
        unit: &[RACED],
    },
    Mutation {
        name: "copies-drop-unfinished",
        package: Package::Server,
        breaks: "a copy is made as a range whose drop is recorded and not done",
        file: "server/src/cluster/pages/copied.rs",
        original: "        if self.drops_unfinished()?.contains(&to) {",
        replacement: "        if self.drops_unfinished()?.contains(&to) && to == 0 {",
        integration: &[],
        unit: &[SHARED],
    },
    Mutation {
        name: "owned-copies-unowned",
        package: Package::Server,
        breaks: "a copy is made whoever owns it, so a node undoes another's copy as it is made",
        file: "server/src/cluster/pages/copied.rs",
        original: "        self.own_copy(to)?;\n",
        replacement: "        let _ = self.own_copy(to);\n",
        integration: &[],
        unit: &[SHARED],
    },
    Mutation {
        name: "owned-copies-anyones",
        package: Package::Server,
        breaks: "a node takes another's ownership of a copy for its own",
        file: "server/src/cluster/pages/owned.rs",
        original: "        if held == name.as_bytes() {",
        replacement: "        if held == name.as_bytes() || to > 0 {",
        integration: &[],
        unit: &[SHARED],
    },
    Mutation {
        name: "owned-copies-kept",
        package: Package::Server,
        breaks: "a copy made keeps its ownership, so no other node may ever undo what it leaves",
        file: "server/src/cluster/pages/copied.rs",
        original: "        let _ = self.disown_copy(to);",
        replacement: "        let _ = to;",
        integration: &[],
        unit: &[SHARED],
    },
    Mutation {
        name: "owned-copies-not-dropped",
        package: Package::Server,
        breaks: "a drop leaves the ownership of a copy left by a node gone for good, so the range is never copied again",
        file: "server/src/cluster/pages/live.rs",
        original: "        self.ranges.disown_copy(range)?;",
        replacement: "        let _ = range;",
        integration: &[],
        unit: &[SHARED],
    },
];
