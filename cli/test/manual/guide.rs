//! The User's Guide's chapters of indexes and storage engines, EXPLAIN,
//! routines and roles (`doc/user/`), run as printed, each of the tables of
//! Getting Started.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel_cli::Dialer;
use turborel_client::agent::Agent;

use super::{Client, Example, examples, options, shown_over};

/// The chapter whose tables the other chapters' examples are of.
const GETTING_STARTED: &str = "user/02-getting-started.md";
/// The users of the guide's database. The first is its owner.
const USERS: [&str; 3] = ["ANN", "BOB", "CAROL"];

/// A database of the guide's users, ANN its owner, and ANN's client,
/// once the examples of Getting Started have made its tables.
fn guide(db: &Database) -> Client {
    for user in USERS {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner(USERS[0]).unwrap();
    let mut ann = Client::of(db, USERS[0]);
    assert!(ann.page(GETTING_STARTED) > 0, "{GETTING_STARTED} shows its examples' output");
    ann
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of Indexes and
/// Storage Engines run as printed, as ANN.
#[test]
fn the_indexes_and_engines_chapter_runs_as_printed() {
    let db = Database::new();
    let mut ann = guide(&db);
    assert!(ann.page("user/12-indexes-and-engines.md") > 0, "it shows its examples' output");
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8. The examples of the EXPLAIN
/// chapter run as printed, as ANN, the database's clock standing still,
/// so no time is shown (R-TEST-5). Each example's maintenance is done
/// before the next runs, so its plans read the statistics the background
/// pass gathers, as those of the EXPLAIN page do.
#[test]
fn the_explain_chapter_runs_as_printed() {
    const PAGE: &str = "user/13-explain.md";
    let db = Database::new();
    db.set_clock(Arc::new(FixedClock::default())).unwrap();
    let mut ann = guide(&db);
    db.maintain().unwrap();
    let all = examples(PAGE);
    for (n, example) in all.iter().enumerate() {
        ann.run(&format!("{PAGE}, from example {n}"), std::slice::from_ref(example), None);
        db.maintain().unwrap();
    }
    assert!(!all.is_empty(), "it shows its examples' output");
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of Routines run as
/// printed, as ANN.
#[test]
fn the_routines_chapter_runs_as_printed() {
    let db = Database::new();
    let mut ann = guide(&db);
    assert!(ann.page("user/14-routines.md") > 0, "it shows its examples' output");
}

/// Verifies: [DESIGN] RULES.md R-DOC-8. The examples of Roles run as
/// printed, each in the session of the user its first line names, ANN's,
/// BOB's or CAROL's, the three kept from one example to the next.
#[test]
fn the_roles_chapter_runs_as_printed() {
    const PAGE: &str = "user/15-roles.md";
    let db = Database::new();
    let mut ann = guide(&db);
    let mut others: Vec<(&str, Agent<Dialer>, turborel_cli::Options)> = USERS[1..]
        .iter()
        .map(|&user| {
            let mut given = options(&ann.server, vec![]);
            user.clone_into(&mut given.user);
            let connection = turborel_cli::connect(&given, || Ok(String::new())).unwrap();
            (user, Agent::connected(Dialer::new(given.clone(), Box::new(|| Ok(String::new()))), connection), given)
        })
        .collect();
    let all = examples(PAGE);
    for (n, example) in all.iter().enumerate() {
        let Example::Sql { sql, shown: printed } = example else { panic!("{PAGE} has no shell session") };
        let user =
            sql.lines().next().and_then(|line| line.strip_prefix("-- ")).unwrap_or_else(|| panic!("{PAGE}, example {n}, names no user"));
        let shown = if user == USERS[0] {
            ann.shown(sql)
        } else {
            let (_, agent, given) = others.iter_mut().find(|(name, ..)| *name == user).unwrap_or_else(|| panic!("{user} is no user"));
            shown_over(agent, given.clone(), sql)
        };
        assert_eq!(Some(shown.as_str()), printed.as_deref(), "{PAGE}, example {n}:\n{sql}");
    }
    assert!(!all.is_empty(), "it shows its examples' output");
}
