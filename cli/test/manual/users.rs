//! The examples of the Operator's Guide's chapter of users and
//! authentication, run as printed, by ANN, the database's owner, of the
//! users BOB and CAROL.

use turborel::db::Database;

use super::{Client, examples};

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D1485, D2600, D2735. The
/// examples of the chapter of users and authentication run as printed, the
/// first by ANN, which hands the database to BOB, and the limits and
/// default role of a user and how a user signs in by BOB.
#[test]
fn the_users_examples_run_as_printed() {
    let db = Database::new();
    for user in ["ANN", "BOB", "CAROL"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("ANN").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let page = "operator/05-users.md";
    let all = examples(page);
    assert_eq!(Client::of(&db, "ANN").run(page, &all[..1], None), 1, "ANN hands the database on");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[1..], None), all.len() - 1, "BOB's");
}
