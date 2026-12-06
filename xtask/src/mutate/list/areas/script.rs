//! The mutations of SCRIPT DATABASE and the client's `\dump` (RULES.md
//! R-TEST-9, D4160 to D4180) cover a script taken by anyone, of every
//! schema when some are named, in an order that ignores what each
//! statement needs, with no COMMIT before a change of user, with no rows
//! when asked for them, and a routine's body ended at its first
//! semicolon.

use super::super::{Mutation, Package};

/// The test of who may take a script.
const OWNERS: &str = "backups::scripts::whole::a_script_is_the_owner_s_and_gives_rows";
/// The test of the schemas named.
const NAMED: &str = "backups::scripts::whole::a_script_of_named_schemas_holds_theirs_alone";
/// The test of tables that reference each other.
const CYCLE: &str = "backups::scripts::whole::tables_that_reference_each_other_are_remade_with_their_rows";
/// The test of the snapshot.
const SNAPSHOT: &str = "backups::scripts::whole::a_script_reads_one_snapshot_while_writers_go_on";

/// The mutations of SCRIPT DATABASE.
pub const SCRIPT: [Mutation; 6] = [
    Mutation {
        name: "script-taken-by-anyone",
        package: Package::Core,
        breaks: "a user neither the owner nor a holder of BACKUP takes the database's script",
        file: "src/db/direct/script.rs",
        original: "    if !holds_well_known(st, auth, BACKUP) {",
        replacement: "    if false && !holds_well_known(st, auth, BACKUP) {",
        integration: &[OWNERS],
        unit: &[],
    },
    Mutation {
        name: "script-schemas-unnamed",
        package: Package::Core,
        breaks: "SCHEMA names schemas but every schema is scripted",
        file: "src/db/direct/script.rs",
        original: "        self.named.is_empty() || self.named.iter().any(|s| s == schema)",
        replacement: "        true || self.named.iter().any(|s| s == schema)",
        integration: &[NAMED],
        unit: &[],
    },
    Mutation {
        name: "script-needs-ignored",
        package: Package::Core,
        breaks: "statements are written in the order made, a view before a table it reads",
        file: "src/db/direct/script/order.rs",
        original: "        for i in from.into_iter().filter(|&i| i != j) {",
        replacement: "        for i in from.into_iter().filter(|&i| i == usize::MAX) {",
        integration: &["backups::scripts::texts"],
        unit: &["db::direct::script::order::tests::needs_come_first"],
    },
    Mutation {
        name: "script-user-changed-in-a-transaction",
        package: Package::Core,
        breaks: "SET SESSION AUTHORIZATION follows a statement in its open transaction, and is refused",
        file: "src/db/direct/script.rs",
        original: "std::iter::once(COMMIT.to_owned()).chain(sql)",
        replacement: "std::iter::empty().chain(sql)",
        integration: &["backups::scripts::database"],
        unit: &[],
    },
    Mutation {
        name: "script-rows-left-out",
        package: Package::Core,
        breaks: "WITH DATA writes no row",
        file: "src/db/direct/script/rows.rs",
        original: "    if cx.rows == ScriptRows::None {",
        replacement: "    if cx.rows != ScriptRows::Files {",
        integration: &[CYCLE, SNAPSHOT],
        unit: &[],
    },
    Mutation {
        name: "dump-body-cut-at-semicolon",
        package: Package::Cli,
        breaks: "\\dump ends a routine's body at its first semicolon, so it runs back cut",
        file: "cli/src/dump.rs",
        original: "    if !sql.contains(SEMICOLON) {",
        replacement: "    if true {",
        integration: &["dumped::a_dump_runs_back_into_an_empty_database"],
        unit: &["dump::tests::statements_are_ended_so_they_run_back"],
    },
];
