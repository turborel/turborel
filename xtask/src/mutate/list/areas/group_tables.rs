//! The mutations of a group's tables of symbols (RULES.md R-TEST-9,
//! D1342). They break the octet that says a chunk is coded by its group's
//! table, which table a chunk is read by, what a chunk so coded is priced
//! at, which columns a group holds a table of, the header's layout bits and
//! its tables' section, the table counted once in memory and in a column's
//! bytes, and a LIKE's steps kept by the group's table itself.

use super::super::{Mutation, Package};

/// The file of texts coded by a table of symbols.
const FSST: &str = "src/engine/columns/fsst.rs";
/// The file of the encodings a chunk is sized in.
const ENCODED: &str = "src/engine/columns/encoded.rs";
/// The file of a column's values as a group writes them.
const FIELDS: &str = "src/engine/columns/fields.rs";
/// The file of a group's header.
const HEADER: &str = "src/engine/columns/group/header.rs";
/// The file of what a group takes in memory.
const SUMMARY: &str = "src/engine/columns/group/summary.rs";
/// The file of the chunks a scan keeps open.
const PREPARED: &str = "src/engine/columns/prepared.rs";
/// The file of a table's bytes by column.
const SIZES: &str = "src/engine/rows/sizes.rs";

/// The test of a table chosen and its texts read back.
const READ_BACK: &str = "engine::columns::fsst::tests::texts_read_back_from_their_codes";
/// The test of a chunk read by its group's table alone.
const BY_GROUP: &str = "engine::columns::fsst::tests::a_chunk_is_read_by_its_groups_table_alone";
/// The test of texts compressed by their parts.
const COMPRESSED: &str = "engine::columns::tests::texts_are_compressed_by_their_parts";
/// The test of what a chunk coded by its group's table is priced at.
const PRICED: &str = "engine::columns::tests::priced::a_chunk_is_priced_by_a_table_of_its_own_and_takes_its_groups_codes";
/// The test of a group that holds a column's table once.
const ONCE: &str = "engine::columns::group::tests::tabled::a_group_holds_a_columns_table_of_symbols_once";
/// The test of a header read back with its tables.
const SHARED: &str = "engine::columns::group::tests::tabled::a_header_read_back_shares_a_columns_table_among_its_chunks";
/// The test of a group with no table, and of the hybrid layout.
const NONE: &str = "engine::columns::group::tests::tabled::a_group_with_no_coded_chunk_holds_no_table_and_the_hybrid_layout_holds_them_too";
/// The test of a header whose tables are cut or damaged.
const DAMAGED: &str = "engine::columns::group::tests::tabled::a_header_whose_tables_are_cut_or_damaged_is_refused";
/// The test of a group's table counted with its chunks' bytes.
const COUNTED: &str = "engine::rows::sizes::tests::a_groups_table_of_symbols_is_counted_once_with_its_chunks";

/// Mechanisms whose removal must fail the requirements of a group's
/// tables of symbols.
pub const GROUP_TABLES: [Mutation; 12] = [
    Mutation {
        name: "group-table-most-symbols-as-a-chunks-own",
        package: Package::Core,
        breaks: "a table holds no more symbols than a chunk's own did, so texts take the codes and escapes they took",
        file: FSST,
        original: "const MOST_SYMBOLS: usize = 255;",
        replacement: "const MOST_SYMBOLS: usize = 64;",
        integration: &[],
        unit: &[READ_BACK],
    },
    Mutation {
        name: "group-table-chunk-not-marked",
        package: Package::Core,
        breaks: "a chunk coded by its group's table does not say so, and where its values' codes begin is read an octet off",
        file: FSST,
        original: "    out.push(OF_GROUP);\n",
        replacement: "",
        integration: &[],
        unit: &[COMPRESSED],
    },
    Mutation {
        name: "group-table-mark-unchecked",
        package: Package::Core,
        breaks: "a chunk whose first octet does not say it is coded by its group's table is decoded by that table",
        file: FSST,
        original: "        if rest.first() != Some(&OF_GROUP) {",
        replacement: "        if rest.first().is_none() {",
        integration: &[],
        unit: &[BY_GROUP],
    },
    Mutation {
        name: "group-table-priced-by-its-own-codes",
        package: Package::Core,
        breaks: "a chunk is priced by its group's table and none of a table of its own, so few texts are coded and encodings move",
        file: ENCODED,
        original: "        let price = base.saturating_add(priced.bytes()).saturating_add(offsets).saturating_add(priced_codes);",
        replacement: "        let price = base.saturating_add(MARK).saturating_add(offsets).saturating_add(codes.min(priced_codes));",
        integration: &[],
        unit: &[PRICED],
    },
    Mutation {
        name: "group-table-chunk-sized-at-its-price",
        package: Package::Core,
        breaks: "a chunk coded by its group's table is sized at its price, so fewer texts fit a page than its bytes allow",
        file: ENCODED,
        original: "        Some((Plan::Fsst, price, base.saturating_add(MARK).saturating_add(offsets).saturating_add(codes)))",
        replacement: "        Some((Plan::Fsst, price, price))",
        integration: &[],
        unit: &[PRICED],
    },
    Mutation {
        name: "group-table-held-of-a-column-not-coded",
        package: Package::Core,
        breaks: "a group holds the table of a column none of whose chunks ended coded by it, decided before its chunks are sized",
        file: FIELDS,
        original: "        if !block.coded.load(Ordering::Relaxed) {",
        replacement: "        if block.table.get().is_none() {",
        integration: &[],
        unit: &[ONCE],
    },
    Mutation {
        name: "group-table-layout-bit-unset",
        package: Package::Core,
        breaks: "a header that ends with tables does not say so, and is refused for the bytes past its end",
        file: HEADER,
        original: "    if tables_of(group).is_empty() { shape } else { shape | TABLED }",
        replacement: "    shape",
        integration: &[],
        unit: &[ONCE, SHARED, NONE],
    },
    Mutation {
        name: "group-table-layout-unknown-bit-passed",
        package: Package::Core,
        breaks: "a header whose layout holds a bit of no section is read, the section's bytes taken for another's",
        file: HEADER,
        original: "        if byte & !(HYBRID | LANED | TABLED) != 0 || byte & (HYBRID | LANED) == HYBRID | LANED {",
        replacement: "        if byte & (HYBRID | LANED) == HYBRID | LANED {",
        integration: &[],
        unit: &[DAMAGED],
    },
    Mutation {
        name: "group-table-shorter-than-its-bytes",
        package: Package::Core,
        breaks: "a table that ends before the bytes its header says it takes is read, the rest passed over",
        file: HEADER,
        original: "            if taken != len {",
        replacement: "            if taken > len {",
        integration: &[],
        unit: &[DAMAGED],
    },
    Mutation {
        name: "group-table-not-given-to-a-run",
        package: Package::Core,
        breaks: "a scan's run reads a chunk kept open with no table of its group, so texts coded by it are refused",
        file: PREPARED,
        original: "        let table = zone.table.as_ref();",
        replacement: "        let table = None;",
        integration: &[],
        unit: &[SHARED],
    },
    Mutation {
        name: "group-table-not-counted-in-memory",
        package: Package::Core,
        breaks: "the cache of headers holds a group's tables of symbols and counts none of their bytes",
        file: SUMMARY,
        original: ".fold(0, usize::saturating_add).saturating_mul(size_of::<Symbols>());",
        replacement: ".fold(0, usize::saturating_add).saturating_mul(0);",
        integration: &[],
        unit: &[SHARED],
    },
    Mutation {
        name: "group-table-bytes-not-shown",
        package: Package::Core,
        breaks: "a column's bytes coded by symbols are shown without the table its group holds of it",
        file: SIZES,
        original: "    add_table(columns, column, group.table_bytes(column));\n",
        replacement: "",
        integration: &[],
        unit: &[COUNTED],
    },
];
