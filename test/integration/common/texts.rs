//! Readers of a query's rows as text, shared by the routine, trigger,
//! spatial and XML tests.

use turborel::db::Session;
use turborel::error::SqlState;

use super::fetched;

/// The rows of `query` in `s`, which must succeed, each its values as
/// text, trailing blanks cut, joined by commas.
pub fn texts(s: &Session, query: &str) -> Vec<String> {
    let mut c = s.open_cursor(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut out = Vec::new();
    while let Some(row) = c.fetch().unwrap_or_else(|e| panic!("{query}: {e}")) {
        out.push(row.iter().map(|v| v.to_string().trim_end().to_owned()).collect::<Vec<_>>().join(","));
    }
    out
}

/// The one row `sql`, a select list, selects from ONE, its values as
/// text joined by commas.
pub fn selected_one(a: &Session, sql: &str) -> String {
    let query = format!("SELECT {sql} FROM ONE");
    let mut c = a.open_cursor(&query).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let row = c.fetch().unwrap_or_else(|e| panic!("{sql}: {e}")).unwrap_or_default();
    row.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

/// The SQLSTATE of the error the query `sql` raises as it is opened or
/// read.
pub fn sqlstate_of(s: &Session, sql: &str) -> SqlState {
    fetched(s, sql).expect_err(sql).sqlstate()
}
