//! The text of each plan a statement noted, by its identifier, in
//! INFORMATION_SCHEMA.STATEMENT_PLANS (RULES.md D3573), and EXPLAIN's last
//! line, which gives the identifier of the plan it shows (RULES.md D3574).

use std::time::Duration;

use turborel::db::{Database, Session};
use turborel::params::Params;

use crate::common::{number, rows};

/// A database whose owner is OWN, with APP's table T keyed by K, of 50
/// rows, BOB granted SELECT on it, and MO granted MONITOR. Its sessions
/// read the CPU clock at each statement, so each notes its plan.
fn planned() -> Database {
    let db = Database::new();
    db.set_cpu_every(Duration::from_nanos(1)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    for k in 0..50 {
        s.run(&format!("INSERT INTO T VALUES ({k}, {})", k % 7)).unwrap();
    }
    s.run("GRANT SELECT ON T TO BOB").unwrap();
    s.commit().unwrap();
    for user in ["OWN", "BOB", "MO"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWN").unwrap();
    let own = db.session("OWN");
    own.run("GRANT MONITOR TO MO").unwrap();
    own.commit().unwrap();
    db
}

/// The plan identifier STATEMENT_STATISTICS gives `s` of the statement
/// whose text begins as `text`.
fn plan_of(s: &Session, text: &str) -> String {
    let sql = format!("SELECT PLAN_ID FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS WHERE STATEMENT_TEXT LIKE '{text}%'");
    rows(s, &sql).unwrap().remove(0)
}

/// The user and text STATEMENT_PLANS shows `s` of the plan `id`, the text
/// as `SHOW` or, if null, `HIDE`, or none if it has no row of it.
fn listed(s: &Session, id: &str) -> Option<String> {
    let sql = format!(
        "SELECT USER_NAME, CASE WHEN PLAN_TEXT IS NULL THEN 'HIDE' ELSE 'SHOW' END FROM INFORMATION_SCHEMA.STATEMENT_PLANS WHERE PLAN_ID = '{id}'"
    );
    rows(s, &sql).unwrap().into_iter().next()
}

/// Verifies: [EXTENSION] RULES.md D3573, D3574. A query's plan, noted by
/// a run that reads the CPU clock, is listed by the PLAN_ID
/// STATEMENT_STATISTICS gives it, with its user, and its text is the plan
/// EXPLAIN shows, each literal written `?`. EXPLAIN's last line gives the
/// same identifier. Its user, the owner and a holder of MONITOR see its
/// text. Another user sees its row, its text null. MC/DC of the text shown
/// is the user's own (shown), MONITOR (shown) and the owner (shown)
/// against another user holding neither (null).
#[test]
fn a_plan_is_listed_by_its_identifier_and_its_text_shown_as_statistics_are() {
    let db = planned();
    let app = db.session("APP");
    rows(&app, "SELECT K FROM T WHERE V = 3").unwrap();
    let id = plan_of(&app, "SELECT K FROM T WHERE V");
    let explained = app.explain("SELECT K FROM T WHERE V = 3", &Params::new()).unwrap();
    assert_eq!(explained.lines().last(), Some(format!("-- plan id: {id}").as_str()), "{explained}");
    let text = "SELECT PLAN_TEXT FROM INFORMATION_SCHEMA.STATEMENT_PLANS WHERE PLAN_ID = ";
    let shown = rows(&app, &format!("{text}'{id}'")).unwrap().remove(0);
    assert!(shown.contains("T.V = ?") && !shown.contains("T.V = 3"), "{shown}");
    for user in ["APP", "OWN", "MO"] {
        assert_eq!(listed(&db.session(user), &id), Some("APP,SHOW".to_owned()), "{user}");
    }
    assert_eq!(listed(&db.session("BOB"), &id), Some("APP,HIDE".to_owned()), "another's");
}

/// Verifies: [EXTENSION] RULES.md D3573. A prepared point read's kept plan
/// is listed by its first execution, under its user. STATEMENTS.KEPT set to
/// 0 forgets every plan, and set again, the kept plan's next execution
/// lists it again, as it begins a new listing. MC/DC of a kept plan listed
/// is its first execution in a listing (listed) against a later one (not
/// listed again, its row as it was).
#[test]
fn a_kept_plan_is_listed_again_once_the_plans_are_forgotten() {
    let db = planned();
    let bob = db.session("BOB");
    let point = bob.prepare("SELECT V FROM APP.T WHERE K = ?").unwrap();
    bob.open_prepared(&point, &[number(3)]).unwrap().fetch().unwrap();
    bob.open_prepared(&point, &[number(4)]).unwrap().fetch().unwrap();
    let id = plan_of(&bob, "SELECT V FROM APP.T WHERE K");
    assert_eq!(listed(&bob, &id), Some("BOB,SHOW".to_owned()));
    let count = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.STATEMENT_PLANS";
    db.set_setting("STATEMENTS.KEPT", &number(0)).unwrap();
    assert_eq!(rows(&bob, count).unwrap(), ["0"], "forgotten, none kept");
    db.set_setting("STATEMENTS.KEPT", &number(100)).unwrap();
    assert_eq!(listed(&bob, &id), None);
    bob.open_prepared(&point, &[number(5)]).unwrap().fetch().unwrap();
    assert_eq!(listed(&bob, &id), Some("BOB,SHOW".to_owned()), "listed again");
}
