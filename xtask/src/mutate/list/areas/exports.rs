//! The mutations of an export's large objects (RULES.md R-TEST-9, D975,
//! D976) cover each one sent by its locator read and written as its
//! value, in hexits if binary, its quotes doubled and its characters
//! whole in CSV, one within a value read whole, the rows of a query that
//! may hold one read a batch at a time, the transaction the export began
//! ended, native rows' large objects after their Rows reply, and an
//! import's hexits.

use super::super::{Mutation, Package};

/// Mechanisms whose removal must fail an export's large objects.
pub const EXPORTS: [Mutation; 11] = [
    Mutation {
        name: "export-blob-hexits",
        package: Package::Client,
        breaks: "a binary large object sent by its locator is written as its raw octets",
        file: "client/src/export/delimited.rs",
        original: "            return lobs.chunks(lob, &mut |chunk| out.write_all(&hexits(chunk)));",
        replacement: "            return lobs.chunks(lob, &mut |chunk| out.write_all(chunk));",
        integration: &[],
        unit: &["export::tests::located_large_objects_are_written_as_their_values"],
    },
    Mutation {
        name: "export-clob-quotes-doubled",
        package: Package::Client,
        breaks: "a quote within a character large object streamed into CSV is written once",
        file: "client/src/export/delimited.rs",
        original: "            out.write_all(if quoted { Cow::Owned(text.replace(QUOTE, QUOTE_TWICE)) } else { Cow::Borrowed(text) }.as_bytes())",
        replacement: "            out.write_all(text.as_bytes())",
        integration: &[],
        unit: &["export::tests::located_large_objects_are_written_as_their_values"],
    },
    Mutation {
        name: "export-clob-chunk-carried",
        package: Package::Client,
        breaks: "a chunk that ends within a character is written as it is, not carried",
        file: "client/src/export/delimited.rs",
        original: "            let cut = char_cut(&carried, carried.len());",
        replacement: "            let cut = carried.len();",
        integration: &[],
        unit: &["export::tests::located_large_objects_are_written_as_their_values"],
    },
    Mutation {
        name: "export-nested-read-whole",
        package: Package::Client,
        breaks: "a large object within a row is written as its locator's description",
        file: "client/src/export/delimited.rs",
        original: "        let whole = if holds_located(v) {",
        replacement: "        let whole = if false {",
        integration: &[],
        unit: &["export::tests::located_large_objects_are_written_as_their_values"],
    },
    Mutation {
        name: "export-batched",
        package: Package::Server,
        breaks: "a query whose columns may hold large objects is sent all at once, its locators unread",
        file: "client/src/export/run.rs",
        original: "        let lobs = statement.columns().iter().any(|c| may_hold_lob(&c.data_type));",
        replacement: "        let lobs = false;",
        integration: &[
            "exports::large_objects_export_as_their_values_and_import_back",
            "exports::nested_large_objects_and_the_transaction_they_are_read_in",
        ],
        unit: &[],
    },
    Mutation {
        name: "export-ends-its-transaction",
        package: Package::Server,
        breaks: "the transaction an export began under autocommit is left active",
        file: "client/src/export/run.rs",
        original: "        if begun && self.in_transaction() {",
        replacement: "        if begun && !self.in_transaction() {",
        integration: &[
            "exports::nested_large_objects_and_the_transaction_they_are_read_in",
            "exports::exports_and_imports_of_large_objects_refused",
        ],
        unit: &[],
    },
    Mutation {
        name: "native-lob-data",
        package: Package::Client,
        breaks: "native rows leave out the octets of a large object sent by its locator",
        file: "client/src/export/native.rs",
        original: "            lobs.chunks(lob, &mut |chunk| frame(out, &Reply::Lob(LobReply::Data(chunk.to_vec()))))?;",
        replacement: "            let _unused = lob;",
        integration: &[],
        unit: &["export::tests::native_rows_carry_large_objects_after_their_rows"],
    },
    Mutation {
        name: "native-numbered",
        package: Package::Client,
        breaks: "native rows give a large object a number that none of the octets sent after them carry",
        file: "client/src/export/native.rs",
        original: "            Ok(Lob::of_locator(l.kind(), number, (l.octets(), l.chars())))",
        replacement: "            Ok(Lob::of_locator(l.kind(), number.wrapping_add(7), (l.octets(), l.chars())))",
        integration: &[],
        unit: &["export::tests::native_rows_carry_large_objects_after_their_rows"],
    },
    Mutation {
        name: "native-filled",
        package: Package::Client,
        breaks: "reading native rows leaves a large object's octets unread",
        file: "client/src/export/native.rs",
        original: "    if found.is_empty() {",
        replacement: "    if true {",
        integration: &[],
        unit: &["export::tests::native_rows_carry_large_objects_after_their_rows"],
    },
    Mutation {
        name: "import-hexits",
        package: Package::Server,
        breaks: "an import sends a binary string column's field as text, not as the octets its hexits write",
        file: "client/src/import/insert.rs",
        original: "        if to.is_binary() {",
        replacement: "        if to.is_numeric() {",
        integration: &["exports::large_objects_export_as_their_values_and_import_back"],
        unit: &[],
    },
    Mutation {
        name: "cli-export-text-refused",
        package: Package::Cli,
        breaks: "`\\export ... text` quotes a field as CSV does, rather than refuse it",
        file: "cli/src/export.rs",
        original: "        let quoting = if self.form == Form::Text { Quoting::Refused } else { Quoting::Quoted };",
        replacement: "        let quoting = Quoting::Quoted;",
        integration: &["exported::large_objects_are_exported_and_imported_by_the_program"],
        unit: &["export::tests::fields_read_back_as_written"],
    },
];
