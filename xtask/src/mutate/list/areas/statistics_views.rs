//! The mutations of the statistics views' later columns and views
//! (RULES.md D3570 to D3577): the plans listed by their identifiers and
//! EXPLAIN's plan id, EXPLAIN of a text with `?`s, the key parts of
//! indexes and the constraints they enforce, the database's threads'
//! CPU, the login event, a member's time and bytes, and a node's own
//! positions.

use super::super::{Mutation, Package};

/// The core's test of a query's plan listed and its text by role.
const LISTED: &str = "statement_plans::a_plan_is_listed_by_its_identifier_and_its_text_shown_as_statistics_are";
/// The core's test of a kept plan listed again.
const KEPT: &str = "statement_plans::a_kept_plan_is_listed_again_once_the_plans_are_forgotten";
/// The core's unit test of the plans' bound.
const BOUND: &str = "system::statements::plans::tests::a_plan_is_listed_once_within_its_bound";

/// The statistics views' mutations, in the order they run.
pub const STATISTICS_VIEWS: [Mutation; 15] = [
    Mutation {
        name: "plans-listed-again",
        package: Package::Core,
        breaks: "a plan listed is listed again, its first text and time replaced and its place counted twice",
        file: "src/system/statements/plans.rs",
        original: "        if kept.by_id.contains_key(&id) {\n            return;\n        }",
        replacement: "        if kept.by_id.contains_key(&id) && id == 0 {\n            return;\n        }",
        integration: &[],
        unit: &[BOUND],
    },
    Mutation {
        name: "plans-past-their-bound",
        package: Package::Core,
        breaks: "one plan more than STATEMENTS.KEPT is kept",
        file: "src/system/statements/plans.rs",
        original: "while kept.order.len() >= bound {",
        replacement: "while kept.order.len() > bound {",
        integration: &[],
        unit: &[BOUND],
    },
    Mutation {
        name: "plans-forgotten-same-listing",
        package: Package::Core,
        breaks: "the plans forgotten begin no new listing, so a kept plan is never listed again",
        file: "src/system/statements/plans.rs",
        original: "        self.listing.fetch_add(1, Ordering::Relaxed);",
        replacement: "        self.listing.load(Ordering::Relaxed);",
        integration: &[KEPT],
        unit: &[BOUND],
    },
    Mutation {
        name: "plans-text-to-everyone",
        package: Package::Core,
        breaks: "every user reads the text of a plan another user's statement noted",
        file: "src/system/statements/plans.rs",
        original: "let shown = every || l.user.as_deref() == Some(seen.auth);",
        replacement: "let shown = true || every || l.user.as_deref() == Some(seen.auth);",
        integration: &[LISTED],
        unit: &[],
    },
    Mutation {
        name: "plan-listed-undescribed",
        package: Package::Core,
        breaks: "a plan is listed as it was made to run, none of its operators described",
        file: "src/db/compiled/plans_listed.rs",
        original: "            Some(optimized) => super::described_physical(st, optimized).explain(),",
        replacement: "            Some(_) => physical.explain(),",
        integration: &[LISTED],
        unit: &[],
    },
    Mutation {
        name: "shown-plan-counted",
        package: Package::Core,
        breaks: "a plan made only to be shown, as a plan listed is described, counts as a statement's planning",
        file: "src/physical/cardinality.rs",
        original: "        if !self.shown {\n            super::plannings::counted();",
        replacement: "        if true {\n            super::plannings::counted();",
        integration: &["equated_joins::a_column_equal_to_a_parameter_gives_its_equal_the_comparison"],
        unit: &[],
    },
    Mutation {
        name: "kept-plan-never-listed",
        package: Package::Core,
        breaks: "a kept plan takes the listing as its own and never lists itself",
        file: "src/physical/kept/filled.rs",
        original: "        let was = self.listed.swap(listing, Ordering::Relaxed);\n        was != listing",
        replacement: "        let was = self.listed.swap(listing, Ordering::Relaxed);\n        was == listing",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "explain-no-plan-id",
        package: Package::Core,
        breaks: "EXPLAIN of a query gives no line of its plan's identifier",
        file: "src/db/explain/overseen.rs",
        original: "        Some(id) => format!(\"{text}-- plan id: {}\\n\", crate::system::key_digits(id)),",
        replacement: "        Some(_) => text,",
        integration: &[LISTED],
        unit: &[],
    },
    Mutation {
        name: "explain-questions-unplanned",
        package: Package::Core,
        breaks: "a text that writes `?`s is planned with no parameters, and refused with SQLSTATE 42000",
        file: "src/db/explain/overseen.rs",
        original: "    (count > 0).then(|| Params::explaining(count))",
        replacement: "    (count > usize::MAX).then(|| Params::explaining(count))",
        integration: &["explain_analyze::monitored::a_text_with_dynamic_parameters_is_explained"],
        unit: &[],
    },
    Mutation {
        name: "index-constraint-of-any-unique",
        package: Package::Core,
        breaks: "a UNIQUE index CREATE INDEX made names a constraint whose columns it does not hold",
        file: "src/system/definition/options.rs",
        original: "t.key_columns(columns, period.as_deref()) == ix.columns,",
        replacement: "t.key_columns(columns, period.as_deref()).len() <= ix.columns.len(),",
        integration: &["index_columns::each_key_part_is_a_row_and_a_constraints_index_names_it"],
        unit: &[],
    },
    Mutation {
        name: "cpu-of-ended-threads-lost",
        package: Package::Core,
        breaks: "a thread's CPU time is dropped as it ends, so the database's time falls",
        file: "src/threads/clocks.rs",
        original: "            kept.ended = kept.ended.saturating_add(thread.spent());",
        replacement: "            kept.ended = kept.ended.max(thread.spent().min(0));",
        integration: &[],
        unit: &["threads::clocks::tests::the_time_of_threads_clocked_never_falls"],
    },
    Mutation {
        name: "login-told-always",
        package: Package::Server,
        breaks: "every login that succeeds is told, SERVER.LOGIN_EVENTS OFF or ON",
        file: "server/src/told.rs",
        original: "                if crate::settings::text(&self.db, LOGIN_EVENTS) == ON {",
        replacement: "                if crate::settings::text(&self.db, LOGIN_EVENTS) != OFF || true {",
        integration: &["diagnostics::a_login_is_told_only_while_login_events_is_on"],
        unit: &[],
    },
    Mutation {
        name: "member-moved-untold",
        package: Package::Server,
        breaks: "a member's feed tells none of the time and bytes it took in",
        file: "src/exec/parallel/remote/feed.rs",
        original: "                shared.moved(fed.member.id, began, moved);",
        replacement: "                let _ = (began, moved);",
        integration: &["spread::progressed::a_spread_part_shows_each_members_rows"],
        unit: &[],
    },
    Mutation {
        name: "member-moved-shows-before-a-morsel",
        package: Package::Core,
        breaks: "a member whose feed moved bytes is shown before it gives a morsel, its rows not known",
        file: "src/exec/progress/spread.rs",
        original: ".filter(|(_, gave)| *gave)",
        replacement: ".filter(|(_, gave)| *gave || !*gave)",
        integration: &[],
        unit: &["exec::progress::spread::tests::a_member_keeps_what_its_feed_moved_last"],
    },
    Mutation {
        name: "replicas-positions-on-every-row",
        package: Package::Server,
        breaks: "every member's row of REPLICAS shows this node's positions as its own",
        file: "server/src/replication/shown.rs",
        original: "        let own = |me: bool, at: u64| if me { count(at) } else { Value::Null };",
        replacement: "        let own = |_: bool, at: u64| count(at);",
        integration: &["replication::nodes_replicate_over_tcp_with_mutual_tls"],
        unit: &[],
    },
];
