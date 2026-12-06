//! The mutations of regular expression functions over vectors (RULES.md
//! R-TEST-9) cover the entries of a dictionary a function over its codes
//! runs (D1291), what a searcher leaves for the next (D1292), the steps
//! of the matcher that marks (D1311), where a search stops or keeps no
//! mark (D1312), and the classes a program reads the characters past
//! ASCII in (D1345, D3650), the loop that takes the rest of a text up
//! to a character it stops at (D3651) and the automaton's pass over it
//! (D3850), the call around the matcher (D1346), and the call's
//! groups read in place and its strings' ASCII read once a vector
//! (D1347), the patterns matched as steps (D1444), the rest of a loop
//! that stops among them (D4030), the scan of a word at a time for
//! where such a loop stops (D4031), and its test of a word for the leads
//! it stops at (D4032).

use super::{Mutation, Package};

/// The file of a dictionary's entries a regular expression function runs.
const ENTRIES: &str = "src/functions/regex/entries.rs";
/// The unit test of a vector of codes against each row's call.
const CODES: &str = "functions::regex::tests::a_vector_of_codes_is_run_as_each_row_is";
/// The unit test of an entry no row reads.
const UNREAD: &str = "functions::regex::tests::an_entry_no_row_reads_is_not_run";
/// The unit test of a dictionary of more entries than rows.
const MORE_ENTRIES: &str = "functions::regex::tests::a_dictionary_of_more_entries_than_rows_is_run_a_row_at_a_time";
/// The unit test of what a searcher done leaves for the next.
const LEFT: &str = "regex::searcher::tests::a_searcher_takes_up_what_the_last_one_left";

/// The unit test of the matchers over characters past ASCII.
const PAST_FOUND: &str = "regex::compile::past::tests::the_matchers_find_what_the_matcher_of_threads_does_past_ascii";
/// The unit test of the automaton's step of each class of them.
const PAST_STEP: &str = "regex::dfa::tests::the_characters_past_ascii_share_a_step_of_their_class";

/// The unit test of a loop that takes the rest of a text up to where it stops.
const REST_STOPS: &str = "regex::bounded::tests::the_rest_of_a_text_is_taken_up_to_a_character_its_loop_stops_at";

/// The unit test of the automaton's pass over the rest of a text.
const REST_PASSED: &str = "regex::dfa::tests::a_scan_passes_over_the_rest_a_loop_takes";
/// The unit test of the scan for where a loop stops, a word at a time.
const WORD_SCAN: &str = "regex::compile::rest::tests::a_scan_a_word_at_a_time_stops_where_one_a_character_at_a_time_does";
/// The unit test of which words may hold a character a loop stops at.
const WORD_MARKED: &str = "regex::compile::rest::tests::a_word_is_marked_where_an_octet_may_begin_a_character_the_loop_stops_at";
/// The unit test of which patterns are matched as steps.
const STEPPED: &str = "regex::onepass::tests::which_patterns_are_matched_as_steps";
/// The unit test of what the steps find.
const STEPS_FOUND: &str = "regex::onepass::tests::the_steps_find_what_the_matcher_of_threads_does";

/// The unit test of a searcher over the corpus.
const CORPUS: &str = "regex::searcher::tests::over_a_corpus_a_searcher_finds_what_the_first_matchers_find";

/// The file of the matcher that marks.
const BOUNDED: &str = "src/regex/bounded.rs";
/// The file of what a program knows of each instruction's step.
const STEPS: &str = "src/regex/compile/steps.rs";
/// The unit test of the instructions the matcher that marks follows.
const FOLLOWED: &str = "regex::bounded::tests::marked_where_ways_meet_it_follows_each_instruction_at_a_position_once";
/// The unit test of marks set a word at a time.
const BY_WORDS: &str = "regex::bounded::tests::marks_set_a_word_at_a_time_are_those_set_one_by_one";
/// The unit test of a text read by its octets against its characters.
const BY_OCTETS: &str = "regex::bounded::tests::a_text_read_by_its_octets_is_matched_as_its_characters_are";

/// The file of the automaton of where matches end.
const DFA: &str = "src/regex/dfa.rs";
/// The unit test of a scan that stops where nothing can match.
const STOPS: &str = "regex::dfa::tests::a_scan_that_can_match_nothing_more_stops";
/// The unit test of a program of few ways.
const FEW_WAYS: &str = "regex::bounded::tests::a_program_of_few_ways_keeps_no_mark_and_finds_the_same";

/// The mutations of regular expression functions over vectors, in the order they run.
pub const REGEX_VECTORS: [Mutation; 56] = [
    Mutation {
        name: "regex-entries-translated-unread",
        package: Package::Core,
        breaks: "TRANSLATE_REGEX of a dictionary's codes translates entries no row reads, and raises of one (D1291)",
        file: "src/functions/regex/translate.rs",
        original: "given.push(match texts.get(n).filter(|_| wanted(n)) {",
        replacement: "given.push(match texts.get(n) {",
        integration: &[],
        unit: &[UNREAD],
    },
    Mutation {
        name: "regex-entries-matched-unread",
        package: Package::Core,
        breaks: "LIKE_REGEX of a dictionary's codes matches entries no row reads, and raises of one (D1291)",
        file: "src/functions/regex.rs",
        original: "let entry = coded.entries.get(e).filter(|_| *wanted);",
        replacement: "let entry = coded.entries.get(e);",
        integration: &[],
        unit: &[UNREAD],
    },
    Mutation {
        name: "regex-entries-read-by-null-rows",
        package: Package::Core,
        breaks: "a row that is null marks its code's entry as read, so the entry is run (D1291)",
        file: ENTRIES,
        original: "if let Some(entry) = read.get_mut(index(code)).filter(|_| !subjects.is_null(n)) {",
        replacement: "if let Some(entry) = read.get_mut(index(code)) {",
        integration: &[],
        unit: &[UNREAD],
    },
    Mutation {
        name: "regex-entries-of-any-dictionary",
        package: Package::Core,
        breaks: "a dictionary of more entries than the vector has rows is run by entry (D1291)",
        file: ENTRIES,
        original: "coded.codes.len() == rows && coded.entries.len() <= rows",
        replacement: "coded.codes.len() == rows",
        integration: &[],
        unit: &[MORE_ENTRIES],
    },
    Mutation {
        name: "regex-entry-given-none-not-null",
        package: Package::Core,
        breaks: "a row whose entry was given a null is given the empty string (D1291)",
        file: ENTRIES,
        original: "if subjects.is_null(n) || given.get(index(code)) != Some(&true) {",
        replacement: "if subjects.is_null(n) {",
        integration: &[],
        unit: &[CODES],
    },
    Mutation {
        name: "regex-entry-of-another-row",
        package: Package::Core,
        breaks: "LIKE_REGEX of a dictionary's codes gives a row the truth value of the entry at the row's own place (D1291)",
        file: "src/functions/regex.rs",
        original: "coded.codes.get(n).is_some_and(|&code| found.get(index(code)) == Some(&true))",
        replacement: "coded.codes.get(n).is_some_and(|_| found.get(n) == Some(&true))",
        integration: &[],
        unit: &[CODES],
    },
    Mutation {
        name: "regex-searcher-takes-nothing-up",
        package: Package::Core,
        breaks: "a searcher of text after text takes up nothing a searcher left (D1292)",
        file: "src/regex.rs",
        original: "let left = self.left.take().unwrap_or_else(|| {",
        replacement: "let left = None.unwrap_or_else(|| {",
        integration: &[],
        unit: &[LEFT],
    },
    Mutation {
        name: "regex-searcher-leaves-nothing",
        package: Package::Core,
        breaks: "a searcher done leaves nothing for the next (D1292)",
        file: "src/regex/searcher.rs",
        original: "        if self.lasting {\n            self.regex.left.leave(",
        replacement: "        if false {\n            self.regex.left.leave(",
        integration: &[],
        unit: &[LEFT],
    },
    Mutation {
        name: "regex-searcher-forgets-what-it-found",
        package: Package::Core,
        breaks: "a searcher done leaves its automaton and forgets what its searches found (D1292)",
        file: "src/regex/searcher.rs",
        original: "self.regex.left.leave(Left { dfa: self.dfa.take(), found: self.found,",
        replacement: "self.regex.left.leave(Left { dfa: self.dfa.take(), found: Found::default(),",
        integration: &[],
        unit: &[LEFT],
    },
    Mutation {
        name: "regex-search-of-one-text-leaves",
        package: Package::Core,
        breaks: "a search of one text alone leaves a searcher with no automaton for the next (D1292)",
        file: "src/regex.rs",
        original: "kept: bounded::Scratch::default(), lasting: false }",
        replacement: "kept: bounded::Scratch::default(), lasting: true }",
        integration: &[],
        unit: &[LEFT],
    },
    Mutation {
        name: "regex-marks-nowhere",
        package: Package::Core,
        breaks: "the matcher that marks marks no instruction it follows, so its ways double at every fork (D1311)",
        file: BOUNDED,
        original: "let goes_on = !meets || self.mark(pc, at);",
        replacement: "let goes_on = true;",
        integration: &[],
        unit: &[FOLLOWED],
    },
    Mutation {
        name: "regex-jump-targets-unmarked",
        package: Package::Core,
        breaks: "an instruction a jump leads to is taken for one no two ways meet at (D1311)",
        file: STEPS,
        original: "Inst::Jump(to) => [Some(*to), None],",
        replacement: "Inst::Jump(_) => [None, None],",
        integration: &[],
        unit: &["regex::compile::steps::tests::two_ways_meet_where_a_fork_or_a_jump_leads"],
    },
    Mutation {
        name: "regex-range-marks-miss-a-set-bit",
        package: Package::Core,
        breaks: "marks set a word at a time take a position marked before for a new one (D1311)",
        file: BOUNDED,
        original: "        if met != 0 {\n            *held |= wanted & ones(",
        replacement: "        if false {\n            *held |= wanted & ones(",
        integration: &[],
        unit: &[BY_WORDS],
    },
    Mutation {
        name: "regex-range-marks-past-the-first",
        package: Package::Core,
        breaks: "marks set a word at a time mark the positions past the first marked before (D1311)",
        file: BOUNDED,
        original: "*held |= wanted & ones(usize::try_from(met.trailing_zeros()).unwrap_or(0));",
        replacement: "*held |= wanted;",
        integration: &[],
        unit: &[BY_WORDS],
    },
    Mutation {
        name: "regex-table-of-the-others",
        package: Package::Core,
        breaks: "an instruction's table holds the characters of ASCII it does not match (D1311)",
        file: STEPS,
        original: ".filter(|octet| set.contains(char::from(*octet)))",
        replacement: ".filter(|octet| !set.contains(char::from(*octet)))",
        integration: &[],
        unit: &["regex::compile::steps::tests::a_table_holds_the_ascii_characters_an_instruction_matches"],
    },
    Mutation {
        name: "regex-loop-ended-by-a-range",
        package: Package::Core,
        breaks: "a loop whose class leaves out a range of characters is ended by the range's first octet alone (D1311)",
        file: STEPS,
        original: ".filter(|octet| first == last && *octet < ASCII)",
        replacement: ".filter(|octet| *octet < ASCII)",
        integration: &[],
        unit: &["regex::compile::steps::tests::a_loop_of_every_character_but_one_of_ascii_is_ended_by_its_octet"],
    },
    Mutation {
        name: "regex-octet-pass-takes-any-ascii",
        package: Package::Core,
        breaks: "a loop run through passes every character of ASCII in its pass over the octets (D1311)",
        file: BOUNDED,
        original: "octets.iter().position(|octet| *octet >= PAST_ASCII || !holds(table, *octet))",
        replacement: "octets.iter().position(|octet| *octet >= PAST_ASCII)",
        integration: &[],
        unit: &[BY_OCTETS],
    },
    Mutation {
        name: "regex-table-step-takes-any-ascii",
        package: Package::Core,
        breaks: "a step of a text read by its octets takes any character of ASCII (D1311)",
        file: BOUNDED,
        original: "passed.ascii.get(pc).map_or_else(|| one(inst, self.text, at), |table| Ok(holds(table, octet)))",
        replacement: "passed.ascii.get(pc).map_or_else(|| one(inst, self.text, at), |_| Ok(true))",
        integration: &[],
        unit: &[BY_OCTETS],
    },
    Mutation {
        name: "regex-scan-reads-on-with-nothing-left",
        package: Package::Core,
        breaks: "the automaton reads a text to its end though no thread is left and its end matches nothing (D1312)",
        file: DFA,
        original: "Some(if barren { DEAD } else { at })",
        replacement: "Some(at)",
        integration: &[],
        unit: &[STOPS],
    },
    Mutation {
        name: "regex-scan-stops-though-the-end-matches",
        package: Package::Core,
        breaks: "the automaton gives a text up where no thread is left though the text's end matches (D1312)",
        file: DFA,
        original: "let barren = threads.is_empty() && !self.closed(program, (&key.0, key.1), (key.2, true)).1;",
        replacement: "let barren = threads.is_empty();",
        integration: &[],
        unit: &[STOPS],
    },
    Mutation {
        name: "regex-straight-run-takes-any-octets",
        package: Package::Core,
        breaks: "a straight run compared at once takes whatever octets the text holds (D1312)",
        file: BOUNDED,
        original: "(within && wanted.is_some() && held == wanted)",
        replacement: "(within && wanted.is_some())",
        integration: &[],
        unit: &[FEW_WAYS],
    },
    Mutation {
        name: "regex-straight-run-past-a-meeting",
        package: Package::Core,
        breaks: "a straight run goes on past an instruction two ways can meet at (D1312)",
        file: STEPS,
        original: ".filter(|after| meets.get(*after) == Some(&false))",
        replacement: ".filter(|_| true)",
        integration: &[],
        unit: &["regex::compile::steps::tests::a_straight_run_ends_where_two_ways_can_meet"],
    },
    Mutation {
        name: "regex-few-ways-begun-anywhere",
        package: Package::Core,
        breaks: "a program whose match may begin anywhere is taken for one of few ways and keeps no mark (D1312)",
        file: STEPS,
        original: "anchored && ways.is_some_and(|ways| ways <= insts.len())",
        replacement: "ways.is_some_and(|ways| ways <= insts.len())",
        integration: &[],
        unit: &[FEW_WAYS],
    },
    Mutation {
        name: "regex-few-ways-of-any-forks",
        package: Package::Core,
        breaks: "a program's forks are not counted, so one of many ways keeps no mark (D1312)",
        file: STEPS,
        original: "Inst::Split(..) => forks = forks.saturating_add(1),",
        replacement: "Inst::Split(..) => {}",
        integration: &[],
        unit: &[FEW_WAYS],
    },
    Mutation {
        name: "regex-few-ways-with-a-loop",
        package: Package::Core,
        breaks: "a program with a loop it does not run through is taken for one of few ways (D1312)",
        file: STEPS,
        original: "                if *to <= pc {\n                    return false;\n                }",
        replacement: "",
        integration: &[],
        unit: &[FEW_WAYS],
    },
    Mutation {
        name: "regex-straight-run-past-the-end",
        package: Package::Core,
        breaks: "a straight run compared at once reads octets past the last position the search reads to (D1312)",
        file: BOUNDED,
        original: "(within && wanted.is_some() && held == wanted)",
        replacement: "(wanted.is_some() && held == wanted)",
        integration: &[],
        unit: &["regex::bounded::tests::a_search_reads_no_character_past_its_last_position"],
    },
    Mutation {
        name: "regex-past-ascii-piece-past-its-range",
        package: Package::Core,
        breaks: "a piece past ASCII is held by a range that ends before it, so a class holds characters its set does not (D3650)",
        file: "src/regex/compile/past.rs",
        original: "ranges.iter().any(|&(first, last)| first <= code && code <= last)",
        replacement: "ranges.iter().any(|&(first, _)| first <= code)",
        integration: &[],
        unit: &[PAST_FOUND],
    },
    Mutation {
        name: "regex-past-ascii-step-of-every-class",
        package: Package::Core,
        breaks: "the automaton keeps one step of all the characters past ASCII, whatever their class (D3650)",
        file: "src/regex/dfa.rs",
        original: "let past = || program.passed.past.as_ref().map(|past| PAST.saturating_add(past.class(u32::from(c))));",
        replacement: "let past = || program.passed.past.as_ref().map(|_| PAST);",
        integration: &[],
        unit: &[PAST_STEP],
    },
    Mutation {
        name: "regex-past-ascii-taken-as-the-first-class",
        package: Package::Core,
        breaks: "the matcher that marks reads every character past ASCII as of the first class, so the wildcard takes a newline past ASCII (D3650)",
        file: BOUNDED,
        original: "Ok(self.text.at(at)?.is_some_and(|c| past.holds(pc, past.class(u32::from(c)))))",
        replacement: "Ok(past.holds(pc, 0))",
        integration: &[],
        unit: &[PAST_FOUND],
    },
    Mutation {
        name: "regex-rest-stops-at-no-ascii",
        package: Package::Core,
        breaks: "a loop that takes the rest of a text goes past an LF its set leaves out, so .*$ matches across lines (D3651)",
        file: "src/regex/compile/rest.rs",
        original: "                self.ascii & bit != 0",
        replacement: "                false",
        integration: &[],
        unit: &[REST_STOPS],
    },
    Mutation {
        name: "regex-rest-stops-at-nothing-past-ascii",
        package: Package::Core,
        breaks: "a loop that takes the rest of a text goes past a newline past ASCII its set leaves out (D3651)",
        file: "src/regex/compile/rest.rs",
        original: "            } else if self.leads & bit != 0 {",
        replacement: "            } else if false {",
        integration: &[],
        unit: &[REST_STOPS],
    },
    Mutation {
        name: "regex-rest-first-stop-of-octets-passed",
        package: Package::Core,
        breaks: "the first character a loop stops at, of a text read by its octets, is passed over in its word (D3651, D3850, D4031)",
        file: "src/regex/compile/rest.rs",
        original: "            if stops {\n                return Ok(Some(at));",
        replacement: "            if stops {\n                return Ok(None);",
        integration: &[],
        unit: &[REST_STOPS, REST_PASSED],
    },
    Mutation {
        name: "regex-rest-first-stop-of-characters-at-the-end",
        package: Package::Core,
        breaks: "the first character a loop stops at, of a text read one character at a time, is put at the end of the text (D3651, D3850)",
        file: "src/regex/compile/rest.rs",
        original: "            if !self.set.contains(c) {\n                return Ok(at);",
        replacement: "            if !self.set.contains(c) {\n                return Ok(to);",
        integration: &[],
        unit: &[REST_PASSED],
    },
    Mutation {
        name: "regex-automaton-rest-passed-to-the-end",
        package: Package::Core,
        breaks: "the automaton passes over the rest of a text to its end past a character the loop stops at (D3850)",
        file: "src/regex/dfa.rs",
        original: "map_or(Ok(len), |stops| stops.first(text, at, len))?;",
        replacement: "map_or(Ok(len), |_| Ok(len))?;",
        integration: &[],
        unit: &[REST_PASSED],
    },
    Mutation {
        name: "regex-automaton-rests-beside-another-thread",
        package: Package::Core,
        breaks: "a state that waits at the loop's set beside another thread passes over the rest, so that thread's match before the end is lost (D3850)",
        file: "src/regex/dfa.rs",
        original: "is_ok_and(|set| threads == [set])",
        replacement: "is_ok_and(|set| threads.contains(&set))",
        integration: &[],
        unit: &[CORPUS],
    },
    Mutation {
        name: "regex-ascii-tail-unread",
        package: Package::Core,
        breaks: "the octets after a string's last whole word are not tested, so a string ending past ASCII is read as ASCII (D1346)",
        file: "src/regex/text.rs",
        original: "high & HIGH_BITS == 0 && rest.is_ascii()",
        replacement: "high & HIGH_BITS == 0",
        integration: &[],
        unit: &["regex::text::tests::ascii_is_tested_a_word_at_a_time_as_an_octet_at_a_time"],
    },
    Mutation {
        name: "regex-group-alone-the-whole-match",
        package: Package::Core,
        breaks: "a whole match replaced by one group's reference gives the whole match (D1346)",
        file: "src/functions/regex/translate.rs",
        original: "return mv.group(group).filter",
        replacement: "return mv.group(0).filter",
        integration: &[],
        unit: &["functions::regex::translate::tests::a_whole_match_replaced_by_one_group_alone_is_its_span"],
    },
    Mutation {
        name: "regex-group-alone-of-its-empty-texts",
        package: Package::Core,
        breaks: "a lone reference is read with the empty characters beside it, so no replacement is one group alone (D1346)",
        file: "src/regex/replace.rs",
        original: ".filter(|piece| !piece.is_empty())",
        replacement: ".filter(|_| true)",
        integration: &[],
        unit: &["regex::replace::tests::which_replacements_are_one_group_alone"],
    },
    Mutation {
        name: "regex-kept-group-ends-where-it-begins",
        package: Package::Core,
        breaks: "a group read where the matcher left it ends where it begins (D1347)",
        file: "src/regex.rs",
        original: "(self.0.get(at), self.0.get(at.checked_add(1)?))",
        replacement: "(self.0.get(at), self.0.get(at))",
        integration: &[],
        unit: &["regex::searcher::tests::over_a_corpus_a_searcher_finds_what_the_first_matchers_find"],
    },
    Mutation {
        name: "regex-vector-ascii-of-every-string",
        package: Package::Core,
        breaks: "every string of a vector of texts is read as one of ASCII, its octets as characters (D1347)",
        file: "src/functions/regex/translate.rs",
        original: "        next >= end\n",
        replacement: "        true\n",
        integration: &[],
        unit: &["functions::regex::tests::texts_of_ascii_and_not_side_by_side_are_each_translated_as_alone"],
    },
    Mutation {
        name: "regex-first-past-ascii-of-the-last-octet",
        package: Package::Core,
        breaks: "the first octet past ASCII of a word is taken from its far end (D1347)",
        file: "src/regex/text.rs",
        original: "high.trailing_zeros() >> 3_u32",
        replacement: "(63 - high.leading_zeros()) >> 3_u32",
        integration: &[],
        unit: &["regex::text::tests::the_first_octet_past_ascii_is_found_a_word_at_a_time"],
    },
    Mutation {
        name: "regex-steps-loop-before-any-literal",
        package: Package::Core,
        breaks: "a loop is matched as one step before a literal it does not stop at, so its shorter ways are lost (D1444)",
        file: "src/regex/onepass.rs",
        original: "Some(Step::Octets(octets)) => octets.first().is_some_and(|first| stops.contains(first)),",
        replacement: "Some(Step::Octets(_)) => true,",
        integration: &[],
        unit: &[STEPPED],
    },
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
        breaks: "the scan for where a loop stops passes a word whose octets are past ASCII, a newline past ASCII missed (D4031)",
        file: "src/regex/compile/rest.rs",
        original: "let beyond = if self.leads == 0 { 0 } else { word & HIGHS };",
        replacement: "let beyond = 0;",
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
        name: "regex-onepass-stops",
        package: Package::Core,
        breaks: "a loop whose class leaves out two octets is matched as steps, slower than the matchers (D3938)",
        file: "src/regex/onepass.rs",
        original: "const STOPS: usize = 1;",
        replacement: "const STOPS: usize = 2;",
        integration: &[],
        unit: &["regex::onepass::tests::which_patterns_are_matched_as_steps"],
    },
    Mutation {
        name: "regex-onepass-maybes",
        package: Package::Core,
        breaks: "a pattern of three optional groups is matched as steps, eight ways tried at worst (D3938)",
        file: "src/regex/onepass.rs",
        original: "const MAYBES: usize = 2;",
        replacement: "const MAYBES: usize = 3;",
        integration: &[],
        unit: &["regex::onepass::tests::which_patterns_are_matched_as_steps"],
    },
    Mutation {
        name: "regex-past-most-cuts",
        package: Package::Core,
        breaks: "a program of exactly the most cuts past ASCII reads each character alone, not in classes (D3938)",
        file: "src/regex/compile/past.rs",
        original: "if cuts.len() > MOST_CUTS {",
        replacement: "if cuts.len() >= MOST_CUTS {",
        integration: &[],
        unit: &["regex::compile::past::tests::classes_are_found_up_to_the_most_cuts"],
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
];
