//! The mutations of a table's keys as rows of words and of texts coded by
//! symbols decoded once a run (RULES.md R-TEST-9, D3900 to D3903) cover a
//! text's octets past the twelve its words hold, compared a row at once and
//! a lane at a time and against a batch's text, a lane's words kept as the
//! rows are laid out again, and a run's codes met before found, kept only of
//! one table, and found again once their slots grow, and a merge's probes
//! asking for their lines ahead (D3901), and a batch's best string of a
//! group copied once (D3903). Turning a run's lookups off when
//! few rows repeat changes no result, so no mutation of it fails a test.

use super::super::{Mutation, Package};

/// The file a key is compared in.
const EQUAL: &str = "src/exec/table/keys/equal.rs";

/// The file a run's codes are found in.
const ALIKE: &str = "src/engine/columns/texts/alike.rs";

/// Texts compared every way a key is.
const TEXTS: &str = "exec::table::keys::tests::texts_compare_by_their_words_and_their_octets";

/// Lines asked for ahead of a merge's probes.
const ASKED: &str = "exec::table::made::wide::tests::merges_ask_for_the_lines_their_probes_read";

/// Rows laid out again.
const LAID: &str = "exec::table::keys::tests::rows_are_laid_out_again_as_lanes_take_their_types";

/// A run's texts decoded once.
const ONCE: &str = "engine::columns::texts::tests::texts_coded_by_symbols_are_decoded_once_a_run";

/// Mechanisms whose removal must fail the key rows' requirements.
pub const KEY_ROWS: [Mutation; 11] = [
    Mutation {
        name: "key-rows-long-text-by-words",
        package: Package::Core,
        breaks: "two rows whose words are equal are equal keys though a text longer than the words hold differs past them (RULES.md D3900)",
        file: EQUAL,
        original: "if mine.get(lane.at).is_none_or(|&first| compared_len(first) <= INLINE) {",
        replacement: "if mine.get(lane.at).is_some() {",
        integration: &[],
        unit: &[TEXTS],
    },
    Mutation {
        name: "key-lane-long-text-by-words",
        package: Package::Core,
        breaks: "a lane of texts compared with a group's by its words alone takes texts that differ past twelve octets for equal (RULES.md D3900)",
        file: EQUAL,
        original: "if a.first().is_none_or(|&first| compared_len(first) <= INLINE) {",
        replacement: "if a.first().is_some() {",
        integration: &[],
        unit: &[TEXTS],
    },
    Mutation {
        name: "key-row-text-by-words",
        package: Package::Core,
        breaks: "a batch's text is equal to a group's whose words are its own though they differ past twelve octets (RULES.md D3900)",
        file: EQUAL,
        original: "if compared_len(given[0]) <= INLINE {",
        replacement: "if compared_len(given[0]) <= usize::MAX {",
        integration: &[],
        unit: &[TEXTS],
    },
    Mutation {
        name: "key-rows-relaid-drop-words",
        package: Package::Core,
        breaks: "rows laid out again as a lane takes its type lose every other lane's words, so groups read as 0 (RULES.md D3900)",
        file: "src/exec/table/keys/rows.rs",
        original: "Some(kept) => into.copy_from_slice(kept),",
        replacement: "Some(_) => {}",
        integration: &[],
        unit: &[LAID],
    },
    Mutation {
        name: "coded-run-never-found",
        package: Package::Core,
        breaks: "a run's rows never find codes met before, so every row is decoded (RULES.md D3902)",
        file: ALIKE,
        original: "            if self.codes_at(n) == codes {",
        replacement: "            if self.codes_at(n) == codes && n == usize::MAX {",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "coded-run-keeps-other-table",
        package: Package::Core,
        breaks: "the codes met of one table are found of a chunk of another, so a row reads the text another table's codes gave (RULES.md D3902)",
        file: ALIKE,
        original: "if !self.table.as_ref().is_some_and(|held| Arc::ptr_eq(held, table)) {",
        replacement: "if self.table.is_none() {",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "coded-run-slots-not-refilled",
        package: Package::Core,
        breaks: "slots grown for a chunk lose the codes met before, so the run decodes them again (RULES.md D3902)",
        file: ALIKE,
        original: "                    *slot = u32::try_from(n.saturating_add(1)).unwrap_or(0);",
        replacement: "",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "merge-asks-no-lines-ahead",
        package: Package::Core,
        breaks: "a table merging a Made asks for none of the slots and rows its probes read (RULES.md D3901)",
        file: "src/exec/table/made.rs",
        original: "self.ahead(made, (places, n), base, &mut lines);",
        replacement: "lines.clear();",
        integration: &[],
        unit: &[ASKED],
    },
    Mutation {
        name: "wide-part-asks-no-lines-ahead",
        package: Package::Core,
        breaks: "a wide partition asks for none of the slots, places and rows its probes read (RULES.md D3901)",
        file: "src/exec/table/made/wide/part.rs",
        original: "self.ahead(&slots, (rows, n), segments, &mut lines);",
        replacement: "lines.clear();",
        integration: &[],
        unit: &[ASKED],
    },
    Mutation {
        name: "best-pick-not-compared",
        package: Package::Core,
        breaks: "a group's pick of a batch is the last string it was offered, not the best (RULES.md D3903)",
        file: "src/exec/table/states/typed/best.rs",
        original: "if best.is_some_and(|best| !self.order.better(candidate, best)) {",
        replacement: "if best.is_some_and(|_| false) {",
        integration: &[],
        unit: &["exec::table::states::typed::best::tests::a_batch_gives_a_group_its_best_string_copied_once"],
    },
    Mutation {
        name: "best-pick-copied-each-time",
        package: Package::Core,
        breaks: "a group's string is copied each time a row of the batch betters it, not once a batch (RULES.md D3903)",
        file: "src/exec/table/states/typed/best.rs",
        original: "        if let Some(slot) = self.picks.at.get_mut(n) {\n            *slot = at;\n        }",
        replacement: "        if let Some(slot) = self.picks.at.get_mut(n) {\n            *slot = at;\n        }\n        self.put(n, candidate);",
        integration: &[],
        unit: &["exec::table::states::typed::best::tests::a_batch_gives_a_group_its_best_string_copied_once"],
    },
];
