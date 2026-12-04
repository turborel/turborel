//! The examples of the Operator's Guide's chapter of users and
//! authentication, run as printed, by ANN, the database's owner, of the
//! users BOB and CAROL.

use turborel::db::Database;

use super::{Client, Example, examples};

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D1485, D2600, D2735, D2743,
/// D2951, D3062. The examples of the chapter of users and authentication
/// run as printed, the first by ANN, which hands the database to BOB, and
/// the limits and default role of a user and how a user signs in by BOB,
/// who grants ANN USER_ADMIN. ANN, a holder, then manages a user of its
/// own. BOB grants CAROL REPLICATION_ADMIN, and CAROL sees its grant. BOB
/// protects CAROL, and ANN is refused CAROL.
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
    let starting = |text: &str| all.iter().position(|e| matches!(e, Example::Sql { sql, .. } if sql.starts_with(text))).unwrap();
    let (granted, replication) = (starting("GRANT USER_ADMIN"), starting("GRANT REPLICATION_ADMIN"));
    assert_eq!(Client::of(&db, "ANN").run(page, &all[..1], None), 1, "ANN hands the database on");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[1..=granted], None), granted, "BOB's");
    let protects = starting("ALTER USER CAROL PROTECTED");
    assert_eq!(Client::of(&db, "ANN").run(page, &all[granted + 1..replication], None), replication - granted - 1, "ANN's, a holder");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[replication..=replication], None), 1, "BOB's grant");
    assert_eq!(Client::of(&db, "CAROL").run(page, &all[replication + 1..protects], None), protects - replication - 1, "CAROL's");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[protects..=protects], None), 1, "BOB protects CAROL");
    assert_eq!(Client::of(&db, "ANN").run(page, &all[protects + 1..], None), all.len() - protects - 1, "ANN refused CAROL");
}
