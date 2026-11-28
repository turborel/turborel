//! The mutations of a LIKE judged of a dictionary's entries once each
//! (RULES.md R-TEST-9, D1253): when the entries are judged, each row
//! kept by its code, nulls left out, entries out of order refused, the
//! answer turned for NOT LIKE, and each entry matched alone where the
//! pattern has no piece to search the arena for.

use super::super::{Mutation, Package};

/// The file of a dictionary's entries judged.
const ENTRIES: &str = "src/engine/columns/judged/entries.rs";

/// The test that compares the entries judged with each row matched alone.
const ONCE: &str = "engine::columns::judged::entries::tests::a_dictionarys_entries_are_judged_once_each";
/// The test of a run's entries gathered.
const GATHERED: &str = "engine::columns::judged::entries::tests::a_runs_dictionaries_are_gathered_and_searched_at_once";
/// The test of the rows gathered judged before a chunk of another kind.
const MIXED: &str = "engine::columns::judged::coded::tests::rows_gathered_are_judged_before_a_chunk_of_another_kind";
/// The test of when the entries are not judged.
const NOT_JUDGED: &str = "engine::columns::judged::entries::tests::a_dictionary_of_more_entries_than_rows_asked_is_not_judged_by_them";

/// Mechanisms whose removal must fail the requirements of a LIKE judged
/// of a dictionary's entries.
pub const LIKE_ENTRIES: [Mutation; 9] = [
    Mutation {
        name: "like-entries-of-fewer-rows",
        package: Package::Core,
        breaks: "every entry of a dictionary is matched for a few rows asked of it",
        file: ENTRIES,
        original: "    if asked.saturating_mul(ROWS_FOR_ENTRIES) < count {",
        replacement: "    if asked == 0 {",
        integration: &[],
        unit: &[NOT_JUDGED],
    },
    Mutation {
        name: "like-entries-row-by-its-place",
        package: Package::Core,
        breaks: "a row is kept by the entry of its place in the chunk, not of its code",
        file: ENTRIES,
        original: "            let Some(code) = chunk.code(n).filter(|&code| code < ends.len()) else { return false };",
        replacement: "            let Some(code) = n.checked_rem(ends.len()) else { return false };",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "like-entries-keep-nulls",
        package: Package::Core,
        breaks: "a null is kept by the entry its code names, where the predicate is unknown",
        file: ENTRIES,
        original: "            if chunk.is_null(n) {\n                continue;\n            }\n",
        replacement: "            if chunk.is_null(n) && these.is_empty() {\n                continue;\n            }\n",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "like-entries-out-of-order-judged",
        package: Package::Core,
        breaks: "a dictionary whose entries do not lie one after another is judged, its rows left out, where decoding it raises an error",
        file: ENTRIES,
        original: "    if !ends.is_sorted() {",
        replacement: "    if ends.is_empty() {",
        integration: &[],
        unit: &[NOT_JUDGED],
    },
    Mutation {
        name: "like-entries-not-turned",
        package: Package::Core,
        breaks: "NOT LIKE keeps the entries the pattern matches",
        file: "src/storage/condition/liked.rs",
        original: "            *kept = *kept != self.not;",
        replacement: "            *kept = *kept != false;",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "like-entries-alone-from-the-first",
        package: Package::Core,
        breaks: "an entry matched alone is read from the arena's start, so a first piece is found of every entry",
        file: "src/value/like/arena.rs",
        original: "                start = end;",
        replacement: "                start = 0;",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "like-gathered-entry-of-the-first-chunk",
        package: Package::Core,
        breaks: "a row of a chunk gathered after another is kept by the entry of its code among the first chunk's entries",
        file: ENTRIES,
        original: "            rows.push((r, base.saturating_add(code)));",
        replacement: "            rows.push((r, code));",
        integration: &[],
        unit: &[GATHERED],
    },
    Mutation {
        name: "like-gathered-judged-after-a-chunk-of-another-kind",
        package: Package::Core,
        breaks: "the rows gathered before a chunk coded by symbols are pushed after its rows, out of order",
        file: "src/engine/columns/judged/coded.rs",
        original: "    gathered.judge(searched, out);\n    let before = out.len();",
        replacement: "    let before = out.len();",
        integration: &[],
        unit: &[MIXED],
    },
    Mutation {
        name: "like-gathered-not-emptied",
        package: Package::Core,
        breaks: "rows judged once are judged and pushed again with the next chunks gathered",
        file: ENTRIES,
        original: "        self.rows.clear();",
        replacement: "",
        integration: &[],
        unit: &[GATHERED],
    },
];
