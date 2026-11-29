//! The mutations of the `<similar predicate>` and the `<normalized
//! predicate>` (RULES.md R-TEST-9, D1446): the anchor at the value's end,
//! the spaces added under PAD SPACE, the escape's error, and the form a
//! value is judged in.

use super::super::{Mutation, Package};

/// The unit test of each form of a pattern's language.
const LANGUAGE: &str = "regex::similar::tests::each_form_has_its_language_8_6";

/// Mechanisms whose removal must fail the requirements of SIMILAR and IS
/// NORMALIZED.
pub const SIMILAR: [Mutation; 4] = [
    Mutation {
        name: "similar-unanchored-end",
        package: Package::Core,
        breaks: "a pattern is matched to a value's start alone, so 'abc' is similar to 'ab'",
        file: "src/regex/similar.rs",
        original: "        anchored.push(Node::End);",
        replacement: "        anchored.push(Node::Empty);",
        integration: &["similar::similar_under_a_collation_8_6"],
        unit: &[LANGUAGE],
    },
    Mutation {
        name: "similar-no-added-spaces",
        package: Package::Core,
        breaks: "under PAD SPACE a value is matched with no spaces added, so 'ab' is not similar to 'ab   '",
        file: "src/regex/similar.rs",
        original: "program.insts.iter().filter(|i| takes_space(i)).count().saturating_sub(1)",
        replacement: "0",
        integration: &["similar::similar_under_a_collation_8_6"],
        unit: &["regex::similar::tests::a_pad_space_collation_adds_spaces_8_6"],
    },
    Mutation {
        name: "similar-escape-alone",
        package: Package::Core,
        breaks: "an escape the pattern gives a meaning, written alone, is 2201B and never 2200C",
        file: "src/regex/similar/read.rs",
        original: "        if !SPECIAL.contains(&c) {",
        replacement: "        if true {",
        integration: &["similar::similar_refusals_8_6"],
        unit: &["regex::similar::tests::the_escape_character_8_6"],
    },
    Mutation {
        name: "normalized-form-ignored",
        package: Package::Core,
        breaks: "IS NORMALIZED judges every value in NFC, whatever form is written",
        file: "src/functions/strings/normalized.rs",
        original: "Ok(normalized(s, self.form)? == s)",
        replacement: "Ok(normalized(s, Form::Nfc)? == s)",
        integration: &["similar::normalized_predicate_8_12", "similar::case_when_similar_and_normalized_6_12"],
        unit: &[],
    },
];
