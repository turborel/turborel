//! Refusals of a statement, rolled back, and the rules they cite, shared
//! by the tests of periods, temporal keys and structured types.

use turborel::db::Session;
use turborel::error::{Code, SqlError};

/// The error `sql` fails with in `s`, rolled back.
pub fn undone(s: &Session, sql: &str) -> SqlError {
    let e = s.run(sql).err().unwrap_or_else(|| panic!("{sql} succeeded"));
    s.rollback().unwrap();
    e
}

/// Asserts `sql` fails in `s` with `code`, its message citing `cited`.
pub fn refused_by(s: &Session, sql: &str, code: Code, cited: &str) {
    let e = undone(s, sql);
    assert_eq!(e.code, code, "{sql}: {e}");
    assert!(e.to_string().contains(cited), "{sql}: {e} does not cite {cited}");
}

/// Asserts `sql` fails in `s` by Syntax Rule `cited`.
pub fn refused_by_rule(s: &Session, sql: &str, cited: &str) {
    refused_by(s, sql, Code::SyntaxRule, cited);
}

/// Asserts `sql` in `s`, read by a cursor if a query, is refused with
/// SQLCODE class `code`, SQLSTATE `state` and a message citing `cited`;
/// rolls back.
pub fn refused_citing(s: &Session, sql: &str, (code, state, cited): (Code, &str, &str)) {
    let e = if sql.starts_with("SELECT") { s.open_cursor(sql).err() } else { s.run(sql).err() };
    let e = e.unwrap_or_else(|| panic!("{sql} was not refused"));
    s.rollback().unwrap();
    let msg = e.to_string();
    assert_eq!((e.code, e.sqlstate().as_str()), (code, state), "{sql}: {msg}");
    assert!(msg.contains(cited), "{sql}: {msg} does not cite {cited}");
}
