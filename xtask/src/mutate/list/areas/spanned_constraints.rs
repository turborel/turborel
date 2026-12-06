//! The mutations of constraints and sequence generators over the ranges of
//! a spanning database (RULES.md R-TEST-9, D3784, D3785, D3787). A UNIQUE
//! constraint leaving out the primary key given no entries, a key another
//! row holds entered again, a check reading its own range alone, a
//! generator drawn on every range, and a match losing its values, each
//! broken.

use super::super::{Mutation, Package};

/// The tests over three ranges.
const UNIQUE: &str = "replicated_state::branches::constrained::a_unique_key_holds_over_the_ranges";
const ORPHAN: &str = "replicated_state::branches::constrained::an_orphan_child_is_refused_over_the_ranges";
const DRAWN: &str = "replicated_state::branches::constrained::sequence_values_are_given_once_over_the_ranges";
/// The wire's unit test.
const READ_BACK: &str = "span::wire::tests::every_message_of_a_branch_reads_back_as_written";

/// Each mechanism taken away, which its tests must then fail.
pub const SPANNED_CONSTRAINTS: [Mutation; 5] = [
    Mutation {
        name: "span-unique-no-entries",
        package: Package::Core,
        breaks: "a UNIQUE constraint leaving out the primary key is held by each range alone, so two ranges hold one key",
        file: "src/db/alter/entries.rs",
        original: "        !primary.iter().all(|p| columns.contains(p))",
        replacement: "        false",
        integration: &[UNIQUE],
        unit: &[],
    },
    Mutation {
        name: "span-unique-entered-again",
        package: Package::Core,
        breaks: "an entry naming another row that holds its key is replaced, so a duplicate is taken",
        file: "src/db/integrity/keys/entries.rs",
        original: "            if self.still_held(st, tx, desc, (&entry, key))? {",
        replacement: "            if !self.still_held(st, tx, desc, (&entry, key))? {",
        integration: &[UNIQUE],
        unit: &[],
    },
    Mutation {
        name: "span-check-own-range",
        package: Package::Core,
        breaks: "a referential check reads its own range alone, so a parent on another range is not found",
        file: "src/db/integrity/references/spanned.rs",
        original: "        if own.keys.contains(&keys) || tx.spanned(|s| s.is_none())? {",
        replacement: "        if true {",
        integration: &[ORPHAN],
        unit: &[],
    },
    Mutation {
        name: "span-sequence-everywhere",
        package: Package::Core,
        breaks: "every range draws a generator's values from its own counter, so two ranges give one value",
        file: "src/db/sequences/ranged.rs",
        original: "        let Some(key) = home_key(self, seq).filter(|key| !own.holds(key)) else { return Ok(None) };",
        replacement: "        let Some(key) = None::<Vec<u8>> else { return Ok(None) };",
        integration: &[DRAWN],
        unit: &[],
    },
    Mutation {
        name: "span-match-values",
        package: Package::Core,
        breaks: "a match is written without its values, so it reads back short",
        file: "src/span/wire/constrained.rs",
        original: "        put_row(out, &m.values);",
        replacement: "",
        integration: &[],
        unit: &[READ_BACK],
    },
];
