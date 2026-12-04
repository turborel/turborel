//! The examples of the Operator's Guide's chapter of users and
//! authentication, run as printed, by ANN, the database's owner, of the
//! users BOB and CAROL.

use turborel::db::Database;

use super::{Client, Example, examples};

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D1485, D2600, D2735, D2743,
/// D2951, D3001, D3002, D3062, D3350, D3351. The examples of the chapter
/// of users and authentication run as printed, the first by ANN, which hands the
/// database to BOB, and the limits and default role of a user and how a
/// user signs in by BOB, who grants ANN USER_ADMIN. ANN, a holder, then
/// manages a user of its own and grants it MONITOR. BOB grants CAROL
/// REPLICATION_ADMIN, and CAROL sees its grant. BOB grants CAROL OPERATOR
/// too, and CAROL sets the storage limit and is refused another setting,
/// turns the database read only and back, and is refused the hold. BOB
/// makes ERIN and protects it, and ANN is refused ERIN.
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
    let (granted, replication, operator) = (starting("GRANT USER_ADMIN"), starting("GRANT REPLICATION_ADMIN"), starting("GRANT OPERATOR"));
    assert_eq!(Client::of(&db, "ANN").run(page, &all[..1], None), 1, "ANN hands the database on");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[1..=granted], None), granted, "BOB's");
    let protects = starting("CREATE USER ERIN");
    assert_eq!(Client::of(&db, "ANN").run(page, &all[granted + 1..replication], None), replication - granted - 1, "ANN's, a holder");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[replication..=replication], None), 1, "BOB's grant");
    assert_eq!(Client::of(&db, "CAROL").run(page, &all[replication + 1..operator], None), operator - replication - 1, "CAROL's");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[operator..=operator], None), 1, "BOB grants OPERATOR");
    assert_eq!(Client::of(&db, "CAROL").run(page, &all[operator + 1..protects], None), protects - operator - 1, "CAROL's, a holder");
    assert_eq!(Client::of(&db, "BOB").run(page, &all[protects..=protects], None), 1, "BOB makes ERIN and protects it");
    assert_eq!(Client::of(&db, "ANN").run(page, &all[protects + 1..], None), all.len() - protects - 1, "ANN refused ERIN");
}
