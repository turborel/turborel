//! The examples of data change delta tables, OLD, NEW and FINAL TABLE, run
//! as printed.

use turborel::db::Database;

use super::Client;

/// Verifies: [ISO/IEC 9075-2:2023 §7.6] [DESIGN] RULES.md R-DOC-8, D174,
/// D175. The examples of delta tables run as printed, as ANN.
#[test]
fn the_delta_table_examples_run_as_printed() {
    let db = Database::new();
    let mut ann = Client::of(&db, "ANN");
    assert!(ann.page("sql/25-delta-tables.md") > 0, "it shows its examples' output");
}
