//! The mutations of the patterns matched as steps (RULES.md R-TEST-9),
//! beside those of `regex_vectors.rs`. They cover the rest of a loop that
//! stops among the steps (D4030), the scan of a word at a time for where
//! such a loop stops (D4031), its test of a word for the leads it stops
//! at (D4032), and the walk of the steps in one loop (D4033). With them
//! are those of the loop that translates a vector of strings (D4034).

use super::{Mutation, Package};

/// The unit test of which patterns are matched as steps.
const STEPPED: &str = "regex::onepass::tests::which_patterns_are_matched_as_steps";
/// The unit test of what the steps find.
const STEPS_FOUND: &str = "regex::onepass::tests::the_steps_find_what_the_matcher_of_threads_does";
/// The unit test of the scan for where a loop stops, a word at a time.
const WORD_SCAN: &str = "regex::compile::rest::tests::a_scan_a_word_at_a_time_stops_where_one_a_character_at_a_time_does";
/// The unit test of which words may hold a character a loop stops at.
const WORD_MARKED: &str = "regex::compile::rest::tests::a_word_is_marked_where_an_octet_may_begin_a_character_the_loop_stops_at";
/// The unit test of the walk of literals and optional groups.
const WALKED: &str = "regex::onepass::tests::literals_and_optional_groups_are_walked_as_the_matcher_of_threads_takes_them";

/// The unit test of TRANSLATE_REGEX over a vector against each row alone.
const TRANSLATED: &str = "functions::regex::translate::tests::a_vector_of_subjects_is_translated_as_each_row_is";
/// The unit test of a subject's start positions in its units.
const STARTED: &str = "functions::regex::tests::a_subject_read_where_it_lies_counts_in_its_units";

/// The mutations of the patterns matched as steps, in the order they run.
pub const REGEX_STEPS: [Mutation; 19] = [
    Mutation {
        name: "regex-steps-rest-past-a-stop",
        package: Package::Core,
        breaks: "the rest of a loop that stops is taken past a character it stops at, so .*$ matches across lines (D4030)",
        file: "src/regex/onepass.rs",
        original: "    Ok(!stops.met(read.text, at, end)?)",
        replacement: "    Ok(true)",
        integration: &[],
        unit: &[STEPS_FOUND],
    },
    Mutation {
        name: "regex-steps-stopping-rest-before-the-match",
        package: Package::Core,
        breaks: "the rest of a loop that stops is matched as a step before the match, where its longest way ends at a stop (D4030)",
        file: "src/regex/onepass.rs",
        original: "Some(Step::Rest { stops: Some(_), .. }) => matches!(next, Some(Step::End)),",
        replacement: "Some(Step::Rest { stops: Some(_), .. }) => matches!(next, Some(Step::End) | None),",
        integration: &[],
        unit: &[STEPPED],
    },
    Mutation {
        name: "regex-steps-loop-before-a-rest-that-must-take-one",
        package: Package::Core,
        breaks: "a loop keeps its longest way alone before a rest that must take a character, which that way may leave none (D4030)",
        file: "src/regex/onepass.rs",
        original: "            Some(Step::Rest { least, .. }) => !*least,",
        replacement: "            Some(Step::Rest { .. }) => true,",
        integration: &[],
        unit: &[STEPPED],
    },
    Mutation {
        name: "regex-steps-rest-of-none-where-one-is-needed",
        package: Package::Core,
        breaks: "a rest that must take a character takes none at the string's end (D4030)",
        file: "src/regex/onepass.rs",
        original: "    if least && at >= end {",
        replacement: "    if false {",
        integration: &[],
        unit: &[STEPS_FOUND],
    },
    Mutation {
        name: "regex-rest-scan-passes-every-word",
        package: Package::Core,
        breaks: "the scan for where a loop stops passes every whole word, its stops in them missed (D4031)",
        file: "src/regex/compile/rest.rs",
        original: "        (within | beyond) != 0\n",
        replacement: "        false\n",
        integration: &[],
        unit: &[WORD_SCAN],
    },
    Mutation {
        name: "regex-rest-scan-passes-words-past-ascii",
        package: Package::Core,
        breaks: "the scan for where a loop stops passes a word whose octets are past ASCII, of a set of many leads, a character past ASCII missed (D4031, D4032)",
        file: "src/regex/compile/rest.rs",
        original: "            None => word & HIGHS,",
        replacement: "            None => 0,",
        integration: &[],
        unit: &[WORD_MARKED],
    },
    Mutation {
        name: "regex-rest-bounds-of-one-octet",
        package: Package::Core,
        breaks: "the bounds of the ASCII a loop's set leaves out are taken as its least alone, the others missed in a word (D4031)",
        file: "src/regex/compile/rest.rs",
        original: "    (least, past)\n",
        replacement: "    (least, least.saturating_add(1))\n",
        integration: &[],
        unit: &[WORD_SCAN],
    },
    Mutation {
        name: "regex-rest-leads-written-long",
        package: Package::Core,
        breaks: "a lead octet is read as one of every code point its bits spell, so 0xE0 of the ASCII a set leaves out marks every word past ASCII (D4031)",
        file: "src/regex/compile/rest.rs",
        original: "    (low <= high).then_some((low, high))",
        replacement: "    (low <= high).then_some((first, high))",
        integration: &[],
        unit: &[WORD_MARKED],
    },
    Mutation {
        name: "regex-rest-leads-tested-none",
        package: Package::Core,
        breaks: "no lead a set leaves out a character of marks a word, so a word holding NEL's lead is passed whole (D4032)",
        file: "src/regex/compile/rest.rs",
        original: "            Some(leads) => leads.iter().fold(0, |marked, &lead| marked | has_zero(word ^ lead)),",
        replacement: "            Some(_) => 0,",
        integration: &[],
        unit: &[WORD_MARKED],
    },
    Mutation {
        name: "regex-rest-few-leads-five",
        package: Package::Core,
        breaks: "a set of five leads is tested lead by lead, past the cost of judging the word (D4032)",
        file: "src/regex/compile/rest.rs",
        original: "const FEW_LEADS: usize = 4;",
        replacement: "const FEW_LEADS: usize = 5;",
        integration: &[],
        unit: &[WORD_MARKED],
    },
    Mutation {
        name: "regex-rest-zero-test-without-complement",
        package: Package::Core,
        breaks: "the test for a zero octet marks an octet past ASCII that is no lead (D4032)",
        file: "src/regex/compile/rest.rs",
        original: "    word.wrapping_sub(ONES) & !word & HIGHS",
        replacement: "    word.wrapping_sub(ONES) & HIGHS",
        integration: &[],
        unit: &[WORD_MARKED],
    },
    Mutation {
        name: "regex-steps-literal-word-unchecked",
        package: Package::Core,
        breaks: "a literal of a word or less is taken wherever the text holds a word, its octets never compared (D4033)",
        file: "src/regex/onepass.rs",
        original: "        if u64::from_le_bytes(*word) & literal.mask != literal.head {",
        replacement: "        if false {",
        integration: &[],
        unit: &[WALKED],
    },
    Mutation {
        name: "regex-steps-literal-past-a-word-unread",
        package: Package::Core,
        breaks: "a literal longer than a word is taken of its first word alone (D4033)",
        file: "src/regex/onepass.rs",
        original: "        if literal.octets.len() <= WORD {",
        replacement: "        if literal.octets.len() <= WORD.saturating_add(4) {",
        integration: &[],
        unit: &[WALKED],
    },
    Mutation {
        name: "regex-steps-way-not-kept",
        package: Package::Core,
        breaks: "an optional group taken keeps no way to come back to, so a step that fails after it fails the match (D4033)",
        file: "src/regex/onepass.rs",
        original: "            *way = (n, at);\n            self.count = self.count.saturating_add(1);",
        replacement: "            *way = (n, at);",
        integration: &[],
        unit: &[WALKED],
    },
    Mutation {
        name: "regex-steps-group-kept-past-going-back",
        package: Package::Core,
        breaks: "a group passed over on going back keeps the bounds it was taken with (D4033)",
        file: "src/regex/onepass.rs",
        original: "            if let Some(Step::Maybe(steps)) = self.steps.get(maybe) {\n                unset(steps, slots);\n            }",
        replacement: "            let _ = maybe;",
        integration: &[],
        unit: &[WALKED],
    },
    Mutation {
        name: "regex-translate-row-cut-from-the-first",
        package: Package::Core,
        breaks: "each string of a vector is cut from the vector's start, not where the last ended (D4034)",
        file: "src/functions/regex/translate.rs",
        original: "        from = to.unwrap_or(from);",
        replacement: "        from = from.min(to.unwrap_or(from));",
        integration: &[],
        unit: &[TRANSLATED],
    },
    Mutation {
        name: "regex-translate-null-row-read",
        package: Package::Core,
        breaks: "a null string of a vector is translated as the empty string it holds (D4034)",
        file: "src/functions/regex/translate.rs",
        original: "texts.text.get(from..to)).filter(|_| !texts.is_null(n));",
        replacement: "texts.text.get(from..to));",
        integration: &[],
        unit: &[TRANSLATED],
    },
    Mutation {
        name: "regex-translate-which-kept-from-the-job",
        package: Package::Core,
        breaks: "the one job of a vector replaces every match whatever occurrence is asked for (D4034)",
        file: "src/functions/regex/translate.rs",
        original: "                            (job.at, job.which) = (at, which);",
        replacement: "                            (job.at, _) = (at, which);",
        integration: &[],
        unit: &[TRANSLATED],
    },
    Mutation {
        name: "regex-translate-first-start-of-the-empty-string",
        package: Package::Core,
        breaks: "the first position names a character of the empty string, which has none (D4034)",
        file: "src/functions/regex/subject.rs",
        original: "            return Ok((self.len() > 0).then_some(0));",
        replacement: "            return Ok(Some(0));",
        integration: &[],
        unit: &[STARTED],
    },
];
