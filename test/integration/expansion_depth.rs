//! \[DESIGN\] The views and routine bodies a statement is bound within,
//! one inside another, nest at most `MAX_EXPANDED` deep (RULES.md D1473,
//! R-CF-6). A view's text and a routine body's are each bound afresh, so
//! the parser's limit of nesting bounds each alone, and this bounds how
//! many nest. Past it a statement is refused, SQLCODE -900, SQLSTATE
//! 0A000, never bound by a recursion as deep as its definitions go. Each
//! test runs on a thread of the stack every thread of Turborel's has, as
//! a statement does (RULES.md D1472).

use turborel::binder::MAX_EXPANDED;
use turborel::db::{Database, Session};

use crate::common::rows;

/// `test` run on a thread of `turborel::threads::builder`.
fn on_a_thread(test: fn()) {
    turborel::threads::builder("expansion-depth".to_owned()).spawn(test).unwrap().join().unwrap();
}

/// A session of schema A, with T of one row.
fn session() -> Session {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (ID INTEGER)").unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1)").unwrap();
    a
}

/// The SQLCODE, SQLSTATE and whether the message names the limit, of
/// what running `sql` raises.
fn refused_past(a: &Session, sql: &str) -> (i32, String, bool) {
    let e = a.run(sql).expect_err(sql);
    let named = e.msg.contains("views and routine bodies");
    assert!(named, "{}", e.msg);
    (e.sqlcode(), e.sqlstate().as_str().to_owned(), named)
}

/// Verifies: [DESIGN] RULES.md D1473, R-CF-6. Views each on the one
/// before nest `MAX_EXPANDED` deep and are read, and the view one deeper
/// is refused as it is defined, its query bound within itself as it is
/// where it is read.
///
/// Regression test (R-TEST-7). It fails without the fix, where views
/// nested without limit, each bound within the one that names it, and
/// where a view's owner's privileges were found twice over at each view of
/// the chain, once for SELECT and once for REFERENCES, so defining the
/// 64th view did not end.
#[test]
fn views_nest_no_deeper_than_the_limit() {
    on_a_thread(views_nest);
}

/// The views of `views_nest_no_deeper_than_the_limit`.
fn views_nest() {
    let a = session();
    a.run("CREATE VIEW V0 AS SELECT ID FROM T").unwrap();
    for k in 1..MAX_EXPANDED {
        a.run(&format!("CREATE VIEW V{k} AS SELECT ID + 1 AS ID FROM V{}", k - 1)).unwrap();
    }
    let top = MAX_EXPANDED - 1;
    assert_eq!(rows(&a, &format!("SELECT ID FROM V{top}")).unwrap(), [MAX_EXPANDED.to_string()]);
    let sql = format!("CREATE VIEW V{MAX_EXPANDED} AS SELECT ID FROM V{top}");
    assert_eq!(refused_past(&a, &sql), (-900, "0A000".to_owned(), true));
}

/// Verifies: [DESIGN] RULES.md D1473, R-CF-6. Views and functions count
/// together, though each function's chain of bodies starts afresh within
/// a view. Of views V1 and on, each reading a function whose body reads
/// the view before, V31 is bound within 63 definitions, itself the first.
/// F32 is bound within 64 and defined, and V32, within 65, is refused.
#[test]
fn views_and_functions_count_together() {
    on_a_thread(views_and_functions);
}

/// The views and functions of `views_and_functions_count_together`.
fn views_and_functions() {
    let a = session();
    a.run("CREATE VIEW V0 AS SELECT ID FROM T").unwrap();
    let function = |k: usize| format!("CREATE FUNCTION F{k} () RETURNS INTEGER READS SQL DATA RETURN (SELECT MAX(ID) FROM V{})", k - 1);
    let view = |k: usize| format!("CREATE VIEW V{k} AS SELECT F{k}() AS ID FROM T");
    let pairs = (MAX_EXPANDED - 1).checked_div(2).unwrap();
    for k in 1..=pairs {
        a.run(&function(k)).unwrap();
        a.run(&view(k)).unwrap();
    }
    assert_eq!(rows(&a, &format!("SELECT ID FROM V{pairs}")).unwrap(), ["1"]);
    a.run(&function(pairs + 1)).unwrap();
    assert_eq!(refused_past(&a, &view(pairs + 1)), (-900, "0A000".to_owned(), true));
}
