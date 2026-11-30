//! The mutations of a query's parts spread over its replica group
//! (RULES.md R-TEST-9, D1511 to D1519). A part spreads only with a
//! spreader, and only past what its rows given back cost. Morsels are
//! dealt here first, a lost morsel is read here, and a failed one is never
//! taken. A window part that spreads is split by morsels. A member reads
//! as the session that asked, and sends its large
//! objects whole. A member's counts are counted, and its messages keep
//! their kinds.

use super::super::{Mutation, Package};

/// The test of every kind of part spread against it read alone.
const SAME_ROWS: &str = "spread::a_spread_part_gives_the_rows_read_on_one_node";
/// The test of a part read as the session that asked it.
const RIGHTS: &str = "spread::a_member_reads_a_part_as_the_session_that_asked_it";

/// Each mechanism of spreading taken away, which its test must then fail.
pub const SPREAD_PARTS: [Mutation; 10] = [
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
];
