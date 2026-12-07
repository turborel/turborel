//! The examples of SCRIPT DATABASE and of the chapter of database
//! scripts, run as printed.

use turborel::db::Database;

use super::Client;

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D4160 to D4169. The examples of
/// SCRIPT DATABASE and of the chapter of database scripts run as printed,
/// by the database's owner, ANN, beside the user BOB, each page in a
/// database of its own.
#[test]
fn the_script_examples_run_as_printed() {
    for page in ["sql/statements/script-database.md", "sql/27-scripts.md"] {
        let db = Database::new();
        db.create_user("ANN", b"x").unwrap();
        db.create_user("BOB", b"x").unwrap();
        db.set_owner("ANN").unwrap();
        let mut ann = Client::of(&db, "ANN");
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}
