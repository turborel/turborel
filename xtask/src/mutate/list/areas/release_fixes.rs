//! The mutations of the defects the release review found (R-TEST-9). The
//! owner `--owner` makes is told once, and Mercator variant B without its
//! standard parallel is refused. An error keeps the rule of SQL/MM and
//! the other standards it cites apart. The graph algorithms' threads are
//! named `turborel-graph-algo-<n>`, and a commit's wall time never goes
//! back. An installed package's file that cannot be read is refused. The
//! program lets go of its database and its log as it returns. The first
//! user owns the database in the record that makes it, and a log that
//! holds it apart from its ownership replays it as the owner. A sync of a
//! record a later view took from the log is a connection lost. The builder
//! of a malformed stored field's error is cold, so the reads of a field
//! stay small enough to inline, and a stored line's points are read in one
//! pass, each in its byte order (D2880). A user created and what its
//! statement gave it are one record, as are a new verifier and its way of
//! signing in, and a user's flags are checked.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const RELEASE_FIXES: [Mutation; 18] = [
    Mutation {
        name: "owner-made-twice",
        package: Package::Turboreld,
        breaks: "the first user `--owner` makes is set the owner again after it owns the database, and its event told twice",
        file: "turboreld/src/users.rs",
        original: "    if owner && db.owner().map_err(failed)?.as_deref() != Some(name) {",
        replacement: "    if owner {",
        integration: &[],
        unit: &["tests::the_owner_made_is_told_once"],
    },
    Mutation {
        name: "mercator-b-parallel-at-equator",
        package: Package::Core,
        breaks: "Mercator variant B without its standard parallel reads it as 0, the equator, not F15",
        file: "src/spatial/srs/projection/cylindrical.rs",
        original: "e.m(params.parallel1.ok_or_else(missing)?)",
        replacement: "e.m(params.parallel1.unwrap_or_default())",
        integration: &[],
        unit: &["spatial::srs::tests::projections::mercator_variant_b_needs_its_standard_parallel"],
    },
    Mutation {
        name: "spatial-rule-in-message",
        package: Package::Core,
        breaks: "an error citing SQL/MM Spatial keeps its citation in its message, and has no rule",
        file: "src/error.rs",
        original: "    \"ISO/IEC 13249-3:2016\",\n",
        replacement: "    \"ISO/IEC 9075:1992\",\n",
        integration: &[],
        unit: &[
            "error::tests::errors_keep_the_rule_of_every_standard_cited",
            "spatial::curves::fault::tests::faults_carry_their_table_16_states",
        ],
    },
    Mutation {
        name: "scoped-threads-unprefixed",
        package: Package::Core,
        breaks: "a statement's scoped threads are named `<kind>-<n>`, without the `turborel-` every thread's name begins with",
        file: "src/threads/scoped.rs",
        original: "super::builder(format!(\"{PREFIX}{kind}-{k}\"))",
        replacement: "super::builder(format!(\"{kind}-{k}\"))",
        integration: &[],
        unit: &["graph::algo::tests::runs::a_runs_threads_are_named_as_the_thread_manager_names_them"],
    },
    Mutation {
        name: "commit-wall-goes-back",
        package: Package::Core,
        breaks: "a commit takes the clock's time though the last commit's is later, so a clock stepped back dates it before",
        file: "src/txn/clock.rs",
        original: "        let after = |last: i64| now.max(last.saturating_add(1));",
        replacement: "        let after = |last: i64| now.max(last.saturating_add(1)).min(now);",
        integration: &["backups::a_commit_is_never_dated_before_the_one_ahead_of_it"],
        unit: &[],
    },
    Mutation {
        name: "commit-wall-forgotten-in-recovery",
        package: Package::Core,
        breaks: "recovery reads the commit records' wall times but keeps none, so a commit after a crash with the clock stepped back is dated before the last one",
        file: "src/db/recovery/analysis.rs",
        original: "                self.wall = self.wall.max(*wall);",
        replacement: "                self.wall = self.wall.min(*wall);",
        integration: &["backups::a_commit_after_a_restart_is_never_dated_before_the_last_before_it"],
        unit: &[],
    },
    Mutation {
        name: "commit-wall-forgotten-in-checkpoint",
        package: Package::Core,
        breaks: "a checkpoint keeps no wall time of the last commit, so a commit after a clean reopen with the clock stepped back is dated before it",
        file: "src/db/files/reopened.rs",
        original: "st.tx.advance_past((image.highest_id, image.highest_timestamp), image.wall);",
        replacement: "st.tx.advance_past((image.highest_id, image.highest_timestamp), i64::MIN);",
        integration: &["backups::a_commit_after_a_restart_is_never_dated_before_the_last_before_it"],
        unit: &[],
    },
    Mutation {
        name: "unread-package-file-absent",
        package: Package::Core,
        breaks: "an installed package's file that cannot be read is taken for one absent, so its digests file passes and a file it names is called changed",
        file: "src/plugin/package/install.rs",
        original: "            if e.kind() == std::io::ErrorKind::NotFound {",
        replacement: "            if e.kind() != std::io::ErrorKind::Interrupted {",
        integration: &[],
        unit: &["plugin::package::tests::installed::a_file_that_cannot_be_read_is_refused_as_unread"],
    },
    Mutation {
        name: "program-databases-kept",
        package: Package::Turboreld,
        breaks: "the server's databases stay where SIGHUP finds them once it stops, so its database and its log are never let go",
        file: "turboreld/src/lib.rs",
        original: "    drop(retaken.databases.lock().unwrap_or_else(PoisonError::into_inner).take());",
        replacement: "    drop(retaken.databases.lock().unwrap_or_else(PoisonError::into_inner).clone());",
        integration: &["closed::the_program_closes_its_log_as_it_returns"],
        unit: &[],
    },
    Mutation {
        name: "first-user-owner-apart",
        package: Package::Core,
        breaks: "the first user's ownership is a record of its own after the user's, so a log cut between them holds users and no owner",
        file: "src/db/users.rs",
        original: "            st.define_user(name, verifier, (act, made))?;",
        replacement: "            st.define_user(name, verifier, (act, UserMade { owns: false, ..made }))?;\n            if first {\n                st.define_owner(name)?;\n            }",
        integration: &["logged::the_first_user_owns_the_database_in_its_own_record"],
        unit: &[],
    },
    Mutation {
        name: "lone-first-user-owns-nothing",
        package: Package::Core,
        breaks: "a log that holds the first user apart from its ownership replays it owning nothing, so the database has users and no owner",
        file: "src/db/users/made.rs",
        original: "        if made.owns || (created && self.owner.is_none()) {",
        replacement: "        if made.owns {",
        integration: &["logged::a_first_user_logged_apart_from_its_ownership_replays_as_the_owner"],
        unit: &[],
    },
    Mutation {
        name: "taken-record-sync-misuse",
        package: Package::Replication,
        breaks: "a sync of a record a later view took from the log fails as a misuse, which a client does not try again, not as a connection lost",
        file: "replication/src/driver/log.rs",
        original: "        if through <= core.op() && core.committed >= through {",
        replacement: "        if through > core.op() {\n            return Some(Err(misuse(\"no such position\")));\n        }\n        if core.committed >= through {",
        integration: &["driver::ended::a_sync_of_a_record_a_later_view_took_is_a_connection_lost"],
        unit: &[],
    },
    Mutation {
        name: "corrupt-not-cold",
        package: Package::Core,
        breaks: "the builder of a malformed stored field's error is not cold, so it is inlined into each read of a field (D2880)",
        file: "src/bytes.rs",
        original: "    #[cold]\n    #[inline(never)]\n    pub fn corrupt(",
        replacement: "    #[inline(never)]\n    pub fn corrupt(",
        integration: &[],
        unit: &["bytes::tests::every_builder_of_an_error_is_cold"],
    },
    Mutation {
        name: "wkb-points-order",
        package: Package::Core,
        breaks: "a stored line's points, read in one pass, are read in the other byte order (D2880)",
        file: "src/geometry/wkb.rs",
        original: "pairs.iter().map(|pair| pair.map(|o| ordinate(o, little))).collect();",
        replacement: "pairs.iter().map(|pair| pair.map(|o| ordinate(o, !little))).collect();",
        integration: &[],
        unit: &["geometry::tests::canonical::stored_points_read_in_one_pass_refuse_every_coordinate_not_finite"],
    },
    Mutation {
        name: "user-made-apart",
        package: Package::Core,
        breaks: "a user created is logged without its limits, way of signing in and default role, so a log cut after its record holds it without them",
        file: "src/db/users.rs",
        original: "            let made = UserMade { owns: first, limits, sign_in, role: role.map(str::to_owned), ..UserMade::default() };",
        replacement: "            let made = UserMade { owns: first, ..UserMade::default() };\n            let _ = (limits, sign_in, role);",
        integration: &["logged::a_user_and_what_its_statement_gave_it_are_one_record"],
        unit: &[],
    },
    Mutation {
        name: "new-verifier-way-apart",
        package: Package::Core,
        breaks: "SIGN IN BY with a new verifier logs the verifier without the way, so the user keeps signing in by certificate alone",
        file: "src/db/users/sign_in.rs",
        original: "            Some(new) => self.define_user(name, Some(new), (Act::Change, UserMade { sign_in: Some(sign_in), ..UserMade::default() })),",
        replacement: "            Some(new) => self.define_user(name, Some(new), (Act::Change, UserMade::default())),",
        integration: &["logged::a_user_and_what_its_statement_gave_it_are_one_record"],
        unit: &[],
    },
    Mutation {
        name: "user-way-not-replayed",
        package: Package::Core,
        breaks: "replay takes no way of signing in from a user's record, so a user of password or certificate signs in by password alone",
        file: "src/db/users/made.rs",
        original: "        if made.sign_in.is_some() {",
        replacement: "        if false {",
        integration: &["logged::a_user_and_what_its_statement_gave_it_are_one_record"],
        unit: &[],
    },
    Mutation {
        name: "user-flags-unchecked",
        package: Package::Core,
        breaks: "a user's record of an unknown flag, or of no verifier that gives something, is read and not refused as corrupt",
        file: "src/db/users/made.rs",
        original: "    if flags & !(VERIFIER | OWNS | LIMITS | SIGN_IN | ROLE | CutoffChange::FLAGS) != 0 || (flags & VERIFIER == 0 && flags != 0) {",
        replacement: "    if false {",
        integration: &[],
        unit: &["db::users::made::tests::a_users_flags_say_what_its_record_gives"],
    },
];
