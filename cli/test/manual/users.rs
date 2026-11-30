//! The examples of the Operator's Guide's chapter of users and
//! authentication, run as printed, by ANN, the database's owner, of the
//! users BOB and CAROL.

use turborel::db::Database;

use super::Client;

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of the chapter of
/// users and authentication run as printed.
#[test]
fn the_users_examples_run_as_printed() {
    let db = Database::new();
    for user in ["ANN", "BOB", "CAROL"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("ANN").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    assert!(Client::of(&db, "ANN").page("operator/05-users.md") > 0, "it shows its examples' output");
}
