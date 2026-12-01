//! The mutations of a query's parts spread over its replica group
//! (RULES.md R-TEST-9, D1511 to D1519). A part spreads only with a
//! spreader, and only past what its rows given back cost. Morsels are
//! dealt here first, a lost morsel is read here, and a failed one is never
//! taken. A window part that spreads is split by morsels. A member reads
//! as the session that asked, and sends its large
//! objects whole. A member's counts are counted, and its messages keep
//! their kinds. A member serves only once applied through a part's
//! position, after a heartbeat and a tick, and a part goes only as far as
//! its morsels leave a member some, with only the functions and collations
//! a member holds. A morsel lands only of the member that began it, and
//! one placed on a member gone is read here. A backup's replay widens
//! the zones of the rows it writes, as a part read there passes zones by.

use super::super::{Mutation, Package};

/// The test of every kind of part spread against it read alone.
const SAME_ROWS: &str = "spread::a_spread_part_gives_the_rows_read_on_one_node";
/// The test of a part read as the session that asked it.
const RIGHTS: &str = "spread::a_member_reads_a_part_as_the_session_that_asked_it";
/// The test of a member's look at a part's position.
const LOOK: &str = "parts::asked::tests::a_member_serves_once_applied_through_and_declines_once_its_wait_is_over";

/// Each mechanism of spreading taken away, which its test must then fail.
pub const SPREAD_PARTS: [Mutation; 19] = [
    Mutation {
        name: "spread-without-spreader",
        package: Package::Server,
        breaks: "a part spreads only on a database no server gave its group's members, so no part spreads",
        file: "src/physical/parallel/spread.rs",
        original: "    if asked == 0 || db.jobs.spreading().get().is_none() {",
        replacement: "    if asked == 0 || db.jobs.spreading().get().is_some() {",
        integration: &[SAME_ROWS],
        unit: &[],
    },
    Mutation {
        name: "window-spread-read-whole",
        package: Package::Server,
        breaks: "a window part that spreads reads its stream whole here by batch, so no member reads its morsels",
        file: "src/exec/parallel/partitioned.rs",
        original: "    if crate::exec::batched(db) && db.spread() == 0 && by_batch {",
        replacement: "    if crate::exec::batched(db) && by_batch {",
        integration: &[SAME_ROWS],
        unit: &[],
    },
    Mutation {
        name: "spread-worth-no-gain",
        package: Package::Core,
        breaks: "a part whose rows given back are as many as it reads is spread",
        file: "src/physical/parallel/spread.rs",
        original: "    if read <= returned {",
        replacement: "    if read < returned {",
        integration: &[],
        unit: &["physical::parallel::spread::tests::a_part_is_worth_the_members_its_rows_given_back_leave_room_for"],
    },
    Mutation {
        name: "placed-members-first",
        package: Package::Core,
        breaks: "a turn's morsels are dealt to members before the threads here",
        file: "src/exec/parallel/remote/placed.rs",
        original: "            if at < here {",
        replacement: "            if at >= here {",
        integration: &[],
        unit: &["exec::parallel::remote::placed::tests::morsels_are_dealt_in_turns_by_threads"],
    },
    Mutation {
        name: "lost-morsel-empty",
        package: Package::Server,
        breaks: "a morsel a member declined or lost gives no rows, not those read here",
        file: "src/exec/parallel/remote.rs",
        original: "                    crate::noted::add(shared.notes.as_deref(), Noted::Rerun, 1);\n                    return Ok(None);",
        replacement: "                    crate::noted::add(shared.notes.as_deref(), Noted::Rerun, 1);\n                    return Ok(Some((Vec::new(), Vec::new())));",
        integration: &[RIGHTS],
        unit: &[],
    },
    Mutation {
        name: "failed-morsel-taken",
        package: Package::Server,
        breaks: "a morsel a member failed is taken with the rows it gave before failing, its error lost",
        file: "src/exec/parallel/remote/feed.rs",
        original: "                    if failed.is_none() {",
        replacement: "                    if failed.is_none() || failed.is_some() {",
        integration: &[SAME_ROWS],
        unit: &[],
    },
    Mutation {
        name: "member-reads-as-anyone",
        package: Package::Server,
        breaks: "a member reads a part whatever the asking session may read",
        file: "src/parts/asked.rs",
        original: "applicable(st.catalog.as_ref(), who, &t.name).0.select)",
        replacement: "applicable(st.catalog.as_ref(), who, &t.name).0.select || !t.name.ident.is_empty())",
        integration: &[RIGHTS],
        unit: &[],
    },
    Mutation {
        name: "large-object-sent-by-reference",
        package: Package::Server,
        breaks: "a member sends a large object it keeps out of line as its own reference, not whole",
        file: "src/exec/parallel/remote/served.rs",
        original: "        if l.inline().is_some() {",
        replacement: "        if l.inline().is_some() || l.octets() > 0 {",
        integration: &[SAME_ROWS],
        unit: &[],
    },
    Mutation {
        name: "member-counts-dropped",
        package: Package::Server,
        breaks: "the rows a member's counted steps counted are not added to the steps here",
        file: "src/exec/parallel/remote.rs",
        original: "            count.stepped(stepped);",
        replacement: "            let _unused = (count, stepped);",
        integration: &[SAME_ROWS],
        unit: &[],
    },
    Mutation {
        name: "done-read-as-rows",
        package: Package::Core,
        breaks: "a part's done message is written as its rows message",
        file: "src/parts/wire.rs",
        original: "const DONE: u8 = 7;",
        replacement: "const DONE: u8 = 6;",
        integration: &[],
        unit: &["parts::wire::tests::every_message_of_a_part_reads_back_as_written"],
    },
    Mutation {
        name: "member-serves-behind",
        package: Package::Core,
        breaks: "a member one record behind the part's position serves it",
        file: "src/parts/asked.rs",
        original: "    if applied.is_some_and(|at| at >= position) {",
        replacement: "    if applied.is_some_and(|at| at.saturating_add(1) >= position) {",
        integration: &[],
        unit: &[LOOK],
    },
    Mutation {
        name: "member-serves-as-its-wait-ends",
        package: Package::Core,
        breaks: "a member behind serves the part once its wait is over, not declining it",
        file: "src/parts/asked.rs",
        original: "    over.then_some(false)",
        replacement: "    over.then_some(true)",
        integration: &[],
        unit: &[LOOK],
    },
    Mutation {
        name: "catch-up-without-tick",
        package: Package::Server,
        breaks: "a member waits a heartbeat alone to have applied through a part's position, not a heartbeat and a tick",
        file: "server/src/replication/parts.rs",
        original: "catch_up: beat.saturating_add(tick) }",
        replacement: "catch_up: beat }",
        integration: &[],
        unit: &["replication::parts::tests::a_member_waits_a_heartbeat_and_a_tick"],
    },
    Mutation {
        name: "spread-past-the-morsels",
        package: Package::Core,
        breaks: "a part spreads to members its morsels leave none for",
        file: "src/physical/parallel/spread.rs",
        original: "    asked.min(worth((read, returned), (degree, workers))).min(morsels.saturating_sub(degree).div_euclid(workers.max(1)))",
        replacement: "    asked.min(worth((read, returned), (degree, workers))).min(morsels.max(1))",
        integration: &[],
        unit: &["physical::parallel::spread::tests::a_part_spreads_only_as_each_bound_leaves_a_member"],
    },
    Mutation {
        name: "typed-function-kept-home",
        package: Package::Core,
        breaks: "a function typed from the registry's is kept home, as one the registry does not hold",
        file: "src/spread/fragment/named.rs",
        original: "            if !same(&g.0, &f.0) && typed.is_none() {",
        replacement: "            if !same(&g.0, &f.0) {",
        integration: &[],
        unit: &["spread::fragment::tests::alone::a_function_goes_as_the_registrys_or_as_typed_from_it"],
    },
    Mutation {
        name: "collation-not-built-in-sent",
        package: Package::Core,
        breaks: "a collation the database holds goes to a member though no member has it built in",
        file: "src/spread/fragment/named.rs",
        original: "        if !ours || !built_in(name) {",
        replacement: "        if !ours {",
        integration: &[],
        unit: &["spread::fragment::tests::alone::a_collation_goes_as_one_held_and_built_in"],
    },
    Mutation {
        name: "landed-from-another-member",
        package: Package::Core,
        breaks: "a member ending another member's morsel lands it, its rows not the morsel's",
        file: "src/exec/parallel/remote/feed.rs",
        original: "                    && matches!(slot, Slot::Started(p, _) if *p == i)",
        replacement: "                    && matches!(slot, Slot::Started(..))",
        integration: &[],
        unit: &["exec::parallel::remote::tests::a_morsel_lands_only_ended_unfailed_by_the_member_that_began_it"],
    },
    Mutation {
        name: "waited-for-a-member-gone",
        package: Package::Core,
        breaks: "a morsel placed on a member that declined the part or was lost is waited for, not read here",
        file: "src/exec/parallel/remote.rs",
        original: "                Slot::Asked(i) if shared.fed.get(*i).is_some_and(|f| f.answer.load(Ordering::Acquire) == OPENED) => {",
        replacement: "                Slot::Asked(i) if shared.fed.get(*i).is_some() => {",
        integration: &[],
        unit: &["exec::parallel::remote::tests::a_morsel_is_waited_for_only_while_its_member_has_the_part_open"],
    },
    Mutation {
        name: "followed-write-zone-unwidened",
        package: Package::Core,
        breaks: "a following database's replay leaves the zone of a row it writes as it was, so a scan told a condition passes the row by",
        file: "src/engine/rows/history.rs",
        original: "                self.zones.widen(id, row, Replaced::Unknown);",
        replacement: "                let _unwidened = (id, row, Replaced::Unknown);",
        integration: &[],
        unit: &["engine::rows::zones::written::replayed::a_replayed_row_widens_its_zone"],
    },
];
