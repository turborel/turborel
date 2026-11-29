//! Mutations of UPPER and LOWER, the full case of every character, the
//! fold bound to its declared type and cut to it, that binding made once
//! of a type, and a vector's fold left to its rows once a length changes
//! (RULES.md R-TEST-9, D1445).

use super::{Mutation, Package};

/// The fold's unit tests.
const FOLDS: &str = "functions::strings::fold::tests::each_character_folds_to_its_full_case";
/// Its cut.
const CUT: &str = "functions::strings::fold::tests::a_fold_longer_than_its_type_is_cut";
/// Its binding.
const BOUND: &str = "functions::strings::fold::tests::a_type_binds_one_fold";
/// Its vectors.
const VECTORS: &str = "functions::strings::fold::tests::a_vector_folds_as_its_rows_do";
/// The integration tests of every character's fold and of the cut.
const EVERY: &str = "case_folding::every_character_with_a_case_folds_6_33";
const LONGER: &str = "case_folding::a_fold_longer_than_its_type_is_cut_with_a_warning_6_33";

/// Each mechanism of the fold broken alone, and the tests that fail.
pub const CASE_FOLDING: [Mutation; 5] = [
    Mutation {
        name: "fold-latin-only",
        package: Package::Core,
        breaks: "UPPER and LOWER fold the simple Latin letters alone, as SQL-92 did",
        file: "src/functions/strings/fold.rs",
        original: "    if s.is_ascii() {\n        return Ok(s.chars().map(ascii).collect());",
        replacement: "    if true {\n        return Ok(s.chars().map(ascii).collect());",
        integration: &[EVERY, "case_folding::an_index_and_an_ordering_of_a_fold_take_the_full_fold"],
        unit: &[FOLDS, VECTORS],
    },
    Mutation {
        name: "fold-never-cut",
        package: Package::Core,
        breaks: "a fold longer than its declared type is kept whole",
        file: "src/functions/strings/fold.rs",
        original: "        if as_long(s, &made) {",
        replacement: "        if true {",
        integration: &[LONGER],
        unit: &[CUT],
    },
    Mutation {
        name: "fold-unbound",
        package: Package::Core,
        breaks: "the binder calls the fold registered, bound to no declared type",
        file: "src/binder/expression.rs",
        original: "        let called = f.0.typed(&types).unwrap_or(f);",
        replacement: "        let called = f;",
        integration: &[LONGER],
        unit: &[],
    },
    Mutation {
        name: "fold-bound-each-call",
        package: Package::Core,
        breaks: "each call of one type is bound to a fold of its own",
        file: "src/functions/strings/fold.rs",
        original: "        if let Some((_, f)) = bound.iter().find(|(t, _)| t == s) {",
        replacement: "        if let Some((_, f)) = bound.iter().find(|_| false) {",
        integration: &["case_folding::an_index_and_an_ordering_of_a_fold_take_the_full_fold"],
        unit: &[BOUND],
    },
    Mutation {
        name: "fold-vector-uncut",
        package: Package::Core,
        breaks: "a vector's fold bound to a declared type keeps a string whose length changed",
        file: "src/functions/over_vectors.rs",
        original: "        if lengths == Lengths::Kept && (made.len() != source.len() || made.chars().count() != source.chars().count()) {",
        replacement: "        if false && (made.len() != source.len() || made.chars().count() != source.chars().count()) {",
        integration: &[LONGER],
        unit: &[VECTORS],
    },
];
