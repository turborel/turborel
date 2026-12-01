//! The SQL Reference Manual's chapter of SQL-invoked routines and
//! persistent stored modules (`doc/sql/26-routines.md`), run as printed.

use std::fmt::Write as _;

use turborel::db::Database;

use super::{Client, Example, examples};

/// The chapter.
const PAGE: &str = "sql/26-routines.md";
/// The users of the chapter's database. The first is its owner, and runs
/// each example whose first line names no other.
const USERS: [&str; 2] = ["ANN", "BOB"];
/// What begins the first line of an example that names its session.
const SESSION_MARK: &str = "-- ";

/// Verifies: [ISO/IEC 9075-4:2006 draft §14.1] [ISO/IEC 9075-2:2023
/// §11.60] RULES.md R-DOC-8, D73, D76, D77. The chapter's examples run as
/// printed, in order, each in the session of the user its first line
/// names, ANN's or BOB's, else ANN's, the two kept from one example to the
/// next. Each example's output is the client's, and the report names every
/// example whose output differs, with what it showed.
#[test]
fn the_routines_chapter_runs_as_printed() {
    let db = Database::new();
    for user in USERS {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner(USERS[0]).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let mut clients = USERS.map(|user| Client::of(&db, user));
    let all = examples(PAGE);
    let mut report = String::new();
    for (n, example) in all.iter().enumerate() {
        let Example::Sql { sql, shown: printed } = example else { panic!("{PAGE} has no shell session") };
        let named = sql.lines().next().and_then(|line| line.strip_prefix(SESSION_MARK));
        let user = named.filter(|name| USERS.contains(name)).unwrap_or(USERS[0]);
        let client = clients.iter_mut().find(|c| c.user == user).unwrap_or_else(|| panic!("{user} is no user"));
        let shown = client.shown(sql);
        if printed.as_deref() != Some(shown.as_str()) {
            writeln!(report, "=== {PAGE}, example {n}, as {user}\n{sql}=== shows\n{shown}=== end").unwrap();
        }
    }
    assert!(report.is_empty(), "{report}");
    assert!(!all.is_empty(), "it shows its examples' output");
}
