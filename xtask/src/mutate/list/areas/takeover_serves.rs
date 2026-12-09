//! The mutations of a takeover that serves at once (RULES.md D4288). A
//! database promoted or recovered to serve keeps a graph index a cut run
//! left begun, leaves it out of its checkpoints, and has the index rebuild
//! job build it again beside the writers, put it in place and log its
//! whole run, forgetting it once built, dropped, or no longer served. Its
//! build yields to a definition of its table, which stops it.

use super::super::{Mutation, Package};

/// The test of a promotion that serves before the build.
const SERVES: &str = "standby::linked::takeover::a_promotion_serves_before_its_cut_graph_is_built_whatever_its_size";
/// The test of writes beside the build.
const WRITES: &str = "standby::linked::takeover::writes_beside_a_background_rebuild_are_in_the_graph_every_member_holds";
/// The test of a second takeover.
const SECOND: &str = "standby::linked::takeover::a_second_takeover_mid_rebuild_builds_the_graph_once";
/// The test of a DROP INDEX.
const DROPPED: &str = "standby::linked::takeover::a_drop_index_before_the_background_rebuild_reaches_it_is_passed_over";
/// The test of a drop that stops the build.
const STOPPED: &str = "standby::linked::takeover::a_drop_while_the_background_rebuild_fills_stops_it_and_succeeds";
/// The test of a definition the build yields to.
const YIELDED: &str = "standby::linked::takeover::a_definition_while_the_background_rebuild_fills_succeeds_and_the_index_is_built_after";
/// The test of a failed build and a restart.
const FAILED: &str = "standby::linked::takeover::a_failed_background_rebuild_is_told_and_tried_again_across_a_restart";
/// The test of a name taken.
const NAMED: &str = "standby::linked::takeover::a_name_taken_meanwhile_stops_no_background_rebuild";
/// The test of a recovery that serves before the build.
const RECOVERED: &str = "standby::linked::cut::recovery_builds_a_graph_whose_whole_run_a_crash_cut";

/// The mutations.
pub const TAKEOVER_SERVES: [Mutation; 13] = [
    Mutation {
        name: "takeover-promotion-defers-nothing",
        package: Package::Core,
        breaks: "a promotion leaves a cut graph index begun and never built again",
        file: "src/db/standby.rs",
        original: "        self.defer_cut_runs()?;\n        self.snapshot()?.note_due_maintenance();",
        replacement: "        self.snapshot()?.note_due_maintenance();",
        integration: &[SERVES],
        unit: &[],
    },
    Mutation {
        name: "takeover-recovery-builds-first",
        package: Package::Core,
        breaks: "a recovery to serve builds a cut graph index before the database serves",
        file: "src/db/files/reopened.rs",
        original: "let deferred = |n: &String| mode == Mode::Serve && torn.contains(n);",
        replacement: "let deferred = |_: &String| false;",
        integration: &[RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "takeover-checkpoint-keeps-the-part",
        package: Package::Core,
        breaks: "a checkpoint records the part of a graph a cut run left, and the next open serves it whole",
        file: "src/db/checkpoint/imaged.rs",
        original: "self.catalog.index(name).is_some() && index.whole_run() != Some(false)",
        replacement: "self.catalog.index(name).is_some() && index.whole_run() != Some(true)",
        integration: &[FAILED],
        unit: &[],
    },
    Mutation {
        name: "takeover-build-left-aside",
        package: Package::Core,
        breaks: "the index built again never takes the cut one's place",
        file: "src/db/linked/rebuilds.rs",
        original: "            st.swap_index((&spec.name, name))?;\n",
        replacement: "",
        integration: &[SERVES],
        unit: &[],
    },
    Mutation {
        name: "takeover-build-unlogged",
        package: Package::Core,
        breaks: "the index built again logs no run of its whole, so a member following keeps its cut copy",
        file: "src/db/linked/rebuilds.rs",
        original: "            st.link_built(name)\n",
        replacement: "            Ok(())\n",
        integration: &[WRITES],
        unit: &[],
    },
    Mutation {
        name: "takeover-deposed-keeps-its-builds",
        package: Package::Core,
        breaks: "a member deposed goes on holding its builds again due",
        file: "src/db/linked/rebuilds.rs",
        original: "        st.tx.forget_rebuilds();\n",
        replacement: "",
        integration: &[SECOND],
        unit: &[],
    },
    Mutation {
        name: "takeover-dropped-fails-the-job",
        package: Package::Core,
        breaks: "an index dropped before its build again fails the job",
        file: "src/db/linked/rebuilds.rs",
        original: "let Some(ix) = current.catalog.index(name).cloned() else { return Ok(None) };",
        replacement: "let ix = current.catalog.index(name).cloned().ok_or_else(|| SqlError::new(Code::Api, \"dropped\"))?;",
        integration: &[DROPPED],
        unit: &[],
    },
    Mutation {
        name: "takeover-built-stays-due",
        package: Package::Core,
        breaks: "an index built again stays noted due, so it is built again for ever",
        file: "src/db/linked/rebuilds.rs",
        original: "            Ok(true) => st.tx.note_rebuild(&name, None),",
        replacement: "            Ok(true) => {}",
        integration: &[SERVES],
        unit: &[],
    },
    Mutation {
        name: "takeover-name-taken",
        package: Package::Core,
        breaks: "a name another index holds fails the build again",
        file: "src/db/linked/rebuilds.rs",
        original: "let free = |n: &String| self.catalog.index(n).is_none() && !self.building.contains(n);",
        replacement: "let free = |_: &String| true;",
        integration: &[NAMED],
        unit: &[],
    },
    Mutation {
        name: "takeover-failure-untold",
        package: Package::Core,
        breaks: "a build again that fails is not told in INDEXES",
        file: "src/db/linked/rebuilds.rs",
        original: "                st.tx.note_rebuild(&name, Some(Rebuild::Failed(e.msg.clone())));\n",
        replacement: "",
        integration: &[FAILED],
        unit: &[],
    },
    Mutation {
        name: "takeover-build-holds-the-table",
        package: Package::Core,
        breaks: "a definition of the table during a build again is refused under LOCKS.WAIT OFF",
        file: "src/txn/locks.rs",
        original: "if !tx.origin.shared.yielded(conflicting.iter().map(|h| h.tx)) && tx.lock_wait == LockWait::NoWait {",
        replacement: "if tx.lock_wait == LockWait::NoWait {",
        integration: &[STOPPED],
        unit: &[],
    },
    Mutation {
        name: "takeover-build-not-stopped",
        package: Package::Core,
        breaks: "a definition of the table waits for the whole build again instead of stopping it",
        file: "src/txn/locks/builds.rs",
        original: "Some(stop) => stop.cancel(),",
        replacement: "Some(_) => {}",
        integration: &[YIELDED],
        unit: &[],
    },
    Mutation {
        name: "takeover-stopped-taken-as-done",
        package: Package::Core,
        breaks: "a build again a definition stopped is forgotten, the index left declining for good",
        file: "src/db/linked/rebuilds.rs",
        original: "if matches!(e.code, Code::Cancelled | Code::Conflict) { Ok(false) } else { Err(e) }",
        replacement: "if matches!(e.code, Code::Cancelled | Code::Conflict) { Ok(true) } else { Err(e) }",
        integration: &[YIELDED],
        unit: &[],
    },
];
