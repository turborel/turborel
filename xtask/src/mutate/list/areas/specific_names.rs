//! The mutations of the generated specific names (R-TEST-9, RULES.md
//! D3410 to D3412). Each takes away one mechanism that keeps a routine's
//! generated specific name from changing once given. The order of
//! creation drawn from the counter of epochs, the epochs a statement made
//! again takes again, the bit of a schema statement's record that says its
//! epochs number its routines, the counter moved past an older record's
//! count, and the counter moved past an older image's orders.

use super::super::{Mutation, Package};

/// Two sessions that each define a procedure and prepare its CALL.
const PREPARED: &str = "specific_names::a_prepared_call_names_its_procedure_as_another_commits";
/// Every kind of routine, kept and skipped.
const KINDS: &str = "specific_names::every_kind_keeps_its_name_and_skips_what_rolled_back";
/// The seeded run of eight sessions.
const INTERLEAVED: &str = "specific_names::interleaved_workers_never_renumber_nor_share_a_number";
/// The names after a restart.
const RESTARTS: &str = "specific_names::names_survive_restarts_and_numbers_go_on";
/// An older record replayed.
const OLDER: &str = "specific_names::an_older_record_numbers_its_routine_as_then";

/// Each mechanism taken away, which its tests must then fail.
pub const SPECIFIC_NAMES: [Mutation; 5] = [
    Mutation {
        name: "specific-names-counted",
        package: Package::Core,
        breaks: "a statement numbers its routines after the catalog as it stands, so a rebase renumbers them (RULES.md D3410)",
        file: "src/db/sequences.rs",
        original: "        Epochs { logged: None, numbering: true, retaken: VecDeque::new(), given: Vec::new() }\n",
        replacement: "        Epochs { logged: None, numbering: false, retaken: VecDeque::new(), given: Vec::new() }\n",
        integration: &[PREPARED, KINDS, INTERLEAVED],
        unit: &[],
    },
    Mutation {
        name: "specific-names-not-retaken",
        package: Package::Core,
        breaks: "a statement made again for its locks draws new epochs, skipping those it took before (RULES.md D3411)",
        file: "src/db/sequences.rs",
        original: "            None => match self.retaken.pop_front() {\n",
        replacement: "            None => match None::<u64> {\n",
        integration: &[],
        unit: &["db::sequences::tests::a_statement_made_again_takes_its_epochs_again"],
    },
    Mutation {
        name: "specific-names-flag-unread",
        package: Package::Core,
        breaks: "a schema statement's record is read as an older one's, so a replay numbers routines by the catalog (RULES.md D3412)",
        file: "src/log/record/definitions.rs",
        original: "    Ok((flags & TYPED != 0, flags & NUMBERED != 0))\n",
        replacement: "    Ok((flags & TYPED != 0, false))\n",
        integration: &[RESTARTS],
        unit: &["log::record::tests::a_definitions_flags_byte_keeps_older_records"],
    },
    Mutation {
        name: "specific-names-older-count-unnoted",
        package: Package::Core,
        breaks: "an older record's count is not noted in the counter, so a routine made after takes its number again (RULES.md D3412)",
        file: "src/db/structured.rs",
        original: "        let created = counted(self);\n        self.sequences.advance_past(created)?;\n",
        replacement: "        let created = counted(self);\n",
        integration: &[OLDER],
        unit: &[],
    },
    Mutation {
        name: "specific-names-older-image-unnoted",
        package: Package::Core,
        breaks: "an older image's orders of creation are not noted in the counter, so a later routine takes one again (RULES.md D3412)",
        file: "src/db/snapshot.rs",
        original: "        self.sequences.advance_past(created)?;\n        for (name, epoch, base) in &snapshot.counters {\n",
        replacement: "        for (name, epoch, base) in &snapshot.counters {\n",
        integration: &[],
        unit: &["db::snapshot::tests::an_older_image_moves_the_counter_past_its_orders_of_creation"],
    },
];
