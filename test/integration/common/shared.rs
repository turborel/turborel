//! Helpers that several suites once wrote alike, each now written once.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Session};
use turborel::disk::io::FileSystem;
use turborel::error::{Code, SqlError};
use turborel::params::Params;

use super::{exec, rows};

/// The database in `dir`, opened from its files by `fs`.
pub fn opened(fs: &Arc<dyn FileSystem>, dir: &Path) -> Database {
    let db = Database::new();
    db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db
}

/// The rows of `sql` in `s`, which must succeed, each value's trailing
/// spaces cut.
pub fn trimmed(s: &Session, sql: &str) -> Vec<String> {
    let mut cursor = s.open_cursor(sql).unwrap();
    let mut out = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        out.push(row.iter().map(|v| v.to_string().trim_end().to_owned()).collect::<Vec<_>>().join(","));
    }
    out
}

/// The rows of `sql` in `s`, which must succeed, each value's leading
/// and trailing spaces cut.
pub fn stripped(s: &Session, sql: &str) -> Vec<String> {
    let mut c = s.open_cursor(sql).unwrap();
    let mut out = Vec::new();
    while let Some(row) = c.fetch().unwrap() {
        out.push(row.iter().map(|v| v.to_string().trim().to_owned()).collect::<Vec<_>>().join(","));
    }
    out
}

/// The SQLCODE class of a refusal, or None if `result` is no refusal.
pub fn code_of<T>(result: Result<T, SqlError>) -> Option<Code> {
    result.err().map(|e| e.code)
}

/// The rows of a query, or the code it failed with.
type Found = Result<Vec<String>, Code>;

/// The rows of `sql` run on one thread, then its rows on 4 threads in
/// morsels of 256 rows, and its plan then.
pub fn serial_then_parallel(s: &Session, sql: &str) -> (Found, Found, String) {
    exec(s, "SET EXECUTOR.DEGREE = 1").unwrap();
    let alone = rows(s, sql);
    for set in ["SET EXECUTOR.DEGREE = 4", "SET EXECUTOR.MORSEL_ROWS = 256", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        exec(s, set).unwrap();
    }
    let shown = s.physical_plan(sql, &Params::new()).unwrap_or_else(|e| panic!("{sql}: {e}"));
    (alone, rows(s, sql), shown)
}

/// Has the maintenance pass of `db` collect with no transaction open, so
/// every version no one reads is collected, with its index entries
/// (RULES.md D920).
pub fn settle(db: &Database) {
    db.maintain().unwrap();
}
