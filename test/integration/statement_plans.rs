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

/// The physical plan `explained`, an EXPLAIN's text, shows, a line for
/// each operator, trimmed.
fn physical(explained: &str) -> Vec<String> {
    let after = explained.lines().skip_while(|l| l.trim() != "-- physical:").skip(1);
    after.take_while(|l| !l.trim().starts_with("--")).map(|l| l.trim().to_owned()).collect()
}

/// The text STATEMENT_PLANS shows `s` of the plan `id`, a line for each
/// operator, trimmed.
fn text_of(s: &Session, id: &str) -> Vec<String> {
    let sql = format!("SELECT PLAN_TEXT FROM INFORMATION_SCHEMA.STATEMENT_PLANS WHERE PLAN_ID = '{id}'");
    rows(s, &sql).unwrap().remove(0).lines().map(|l| l.trim().to_owned()).collect()
}

/// Verifies: [EXTENSION] RULES.md D3578, D3573, D3574. A prepared query's
/// kept plan, a point read made before its values are known and a plan
/// learned with its values alike, is listed by the identifier EXPLAIN of
/// its text with literals gives, and its text is the physical plan that
/// EXPLAIN shows, each operator described with its expressions, each
/// literal written `?`. MC/DC of the text is a kept plan planned again
/// to be shown (its expressions) against the plan as kept (none).
#[test]
fn a_kept_plan_has_the_identifier_and_text_explain_gives_its_text_with_literals() {
    let db = planned();
    let app = db.session("APP");
    app.run("CREATE INDEX T_V ON T (V)").unwrap();
    app.commit().unwrap();
    let point = app.prepare("SELECT V FROM APP.T WHERE K = ?").unwrap();
    let learned = app.prepare("SELECT K FROM APP.T WHERE V = ? AND K < 40").unwrap();
    for v in 1..9 {
        app.open_prepared(&point, &[number(v)]).unwrap().fetch().unwrap();
        app.open_prepared(&learned, &[number(v)]).unwrap().fetch().unwrap();
    }
    for (text, literal) in [
        ("SELECT V FROM APP.T WHERE K", "SELECT V FROM APP.T WHERE K = 3"),
        ("SELECT K FROM APP.T WHERE V", "SELECT K FROM APP.T WHERE V = 3 AND K < 40"),
    ] {
        let id = plan_of(&app, text);
        let explained = app.explain(literal, &Params::new()).unwrap();
        assert_eq!(explained.lines().last(), Some(format!("-- plan id: {id}").as_str()), "{explained}");
        let shown: Vec<String> = physical(&explained).into_iter().map(|l| l.replace("= 3", "= ?").replace("< 40", "< ?")).collect();
        assert_eq!(text_of(&app, &id), shown, "{explained}");
        assert!(shown.iter().any(|l| l.contains("= ?")), "its expressions: {shown:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3578. A statement its session runs for
/// the first time notes its plan though it reads no CPU clock, so its row
/// of STATEMENT_STATISTICS shows its plan from its first call, and the plan
/// is listed. Past STATEMENTS.KEPT, a plan no tally holds is forgotten
/// first, so every PLAN_ID STATEMENT_STATISTICS shows has its row in
/// STATEMENT_PLANS. MC/DC of a plan noted is the first call of a text
/// reading no clock (noted) against a plan a tally holds past the bound
/// (kept).
#[test]
fn every_plan_statistics_show_is_listed_from_a_statements_first_call() {
    let db = Database::new();
    // Only a session's first two statements read the clock.
    db.set_cpu_every(Duration::from_secs(3_600)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    db.set_setting("STATEMENTS.KEPT", &number(4)).unwrap();
    let s = db.session("APP");
    for k in 0..20 {
        s.run(&format!("INSERT INTO T VALUES ({k}, {})", k % 7)).unwrap();
    }
    s.commit().unwrap();
    for query in [
        "SELECT K FROM T WHERE V = 3 AND K > 2",
        "SELECT COUNT(*) FROM T WHERE V < 3",
        "SELECT V, COUNT(*) FROM T GROUP BY V",
        "SELECT K FROM T ORDER BY V, K",
        "SELECT DISTINCT V FROM T",
        "SELECT V FROM T WHERE K < 5",
    ] {
        rows(&s, query).unwrap();
    }
    // Called most, its tally is not the one a new one takes the place of.
    for _ in 0..2 {
        rows(&s, "SELECT V FROM T WHERE K < 5").unwrap();
    }
    let all = rows(&s, "SELECT STATEMENT_TEXT, PLAN_ID FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS").unwrap();
    let found = all.iter().find(|r| r.starts_with("SELECT V FROM T WHERE K"));
    let id = found.and_then(|r| r.rsplit(',').next()).unwrap_or_else(|| panic!("{all:?}")).to_owned();
    assert_eq!(id.len(), 16, "noted by its first call: {id}");
    assert_eq!(listed(&s, &id), Some("APP,SHOW".to_owned()));
    let unlisted = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS S WHERE S.PLAN_ID IS NOT NULL \
                    AND NOT EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.STATEMENT_PLANS P WHERE P.PLAN_ID = S.PLAN_ID)";
    assert_eq!(rows(&s, unlisted).unwrap(), ["0"], "every plan shown listed");
}
