//! \[EXTENSION\] The SQL the ranges client sends, and what its failures
//! mean to a transaction (RULES.md D3792). The keys and values are the
//! table KV of the client's schema, RANGES unless named. On a spanning
//! database KV is one table over every range, its rows on the ranges
//! their keys go to, so the node a connection reached reads and writes
//! each key where it lies.
//!
//! ```sql
//! CREATE TABLE KV (K VARCHAR(1000) PRIMARY KEY, V VARCHAR(32000))
//! ```

use super::{RangeError, Result};
use crate::Failure;
use crate::agent::Connected;
use crate::connection::Outcome;

/// \[EXTENSION\] The schema of a cluster's ranges' keys, unless named.
pub const SCHEMA_DEFAULT: &str = "RANGES";

/// The SQLCODE of a statement that changed no row, no data
/// [ISO/IEC 9075:1992 §22.1].
const NO_DATA: i32 = 100;

/// The error of a link lost as a commit was asked, its outcome unknown.
pub(super) fn lost(why: &str) -> RangeError {
    RangeError::Unknown(format!("[EXTENSION] RULES.md D3792: {why}"))
}

/// `failure` as a range's error: a serialization failure a conflict, a
/// connection's failure as a commit was asked an unknown outcome, and any
/// other as told.
fn of(failure: Failure, committing: bool) -> RangeError {
    // Two transactions making one key's row at once is a conflict too, as
    // the second's insert meets the first's row. A row another
    // transaction changed unseen asks the transaction run again.
    if failure.sqlstate.starts_with("40") || failure.sqlstate.starts_with("23") || failure.sqlcode == -911_i32 {
        return RangeError::Conflict(failure.message);
    }
    if committing && failure.sqlstate.starts_with("08") {
        return lost(&failure.message);
    }
    RangeError::Failed(failure)
}

/// `text` as an SQL character literal.
pub(super) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The rows `sql` gives, each its values as text.
pub(super) fn rows(c: &mut Connected, sql: &str) -> Result<Vec<Vec<String>>> {
    match c.query(sql).map_err(|f| of(f, false))? {
        Outcome::Rows { rows, .. } => Ok(rows.iter().map(|r| r.iter().map(ToString::to_string).collect()).collect()),
        Outcome::Done(_) => Ok(Vec::new()),
    }
}

/// Runs `sql`, giving nothing back.
pub(super) fn run(c: &mut Connected, sql: &str) -> Result<()> {
    c.query(sql).map(drop).map_err(|f| of(f, false))
}

/// Runs `sql`, a change, giving whether it changed a row.
fn changed(c: &mut Connected, sql: &str) -> Result<bool> {
    match c.query(sql).map_err(|f| of(f, false))? {
        Outcome::Done(done) => Ok(done.sqlcode != NO_DATA),
        Outcome::Rows { .. } => Ok(true),
    }
}

/// Commits the transaction `c` runs. A connection lost as it is asked
/// leaves its outcome unknown.
pub(super) fn commit(c: &mut Connected) -> Result<()> {
    c.query("COMMIT").map(drop).map_err(|f| of(f, true))
}

/// Begins a transaction on `c` at SERIALIZABLE, as a session's
/// transactions are READ COMMITTED unless told.
pub(super) fn begin(c: &mut Connected) -> Result<()> {
    run(c, "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
}

/// Runs `step` as one SERIALIZABLE transaction, committed if it gives its
/// outcome and `keep` says so of it, else rolled back.
pub(super) fn within<T>(c: &mut Connected, keep: impl Fn(&T) -> bool, step: impl FnOnce(&mut Connected) -> Result<T>) -> Result<T> {
    begin(c)?;
    match step(c) {
        Ok(done) => {
            run(c, if keep(&done) { "COMMIT" } else { "ROLLBACK" })?;
            Ok(done)
        }
        Err(e) => {
            // A rollback that fails leaves the connection to be dropped.
            let _dropped = run(c, "ROLLBACK");
            Err(e)
        }
    }
}

/// The whole number `text` holds, 0 if none.
pub(super) fn number(text: Option<&String>) -> u64 {
    text.and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0)
}

/// The value of `key` in `schema`'s KV, none if it holds none.
pub(super) fn get(c: &mut Connected, schema: &str, key: &str) -> Result<Option<String>> {
    let found = rows(c, &format!("SELECT V FROM {schema}.KV WHERE K = {} AND V IS NOT NULL", quoted(key)))?;
    Ok(found.into_iter().next().and_then(|row| row.into_iter().next()))
}

/// Writes `value` to `key` in `schema`'s KV, its row made if it has none.
pub(super) fn put(c: &mut Connected, schema: &str, (key, value): (&str, &str)) -> Result<()> {
    let (key, value) = (quoted(key), quoted(value));
    if changed(c, &format!("UPDATE {schema}.KV SET V = {value} WHERE K = {key}"))? {
        return Ok(());
    }
    run(c, &format!("INSERT INTO {schema}.KV (K, V) VALUES ({key}, {value})"))
}

/// \[EXTENSION\] Makes KV in `schema` if it is not there, and the schema
/// too if it is not.
///
/// # Errors
///
/// As the definitions fail.
pub(super) fn define(c: &mut Connected, schema: &str) -> Result<()> {
    let made = run(c, &format!("SELECT COUNT(*) FROM {schema}.KV")).is_ok();
    if made {
        return run(c, "COMMIT");
    }
    run(c, "ROLLBACK")?;
    let table = "KV (K VARCHAR(1000) PRIMARY KEY, V VARCHAR(32000))";
    if run(c, &format!("CREATE TABLE {schema}.{table}")).is_err() {
        // The schema is not there either.
        run(c, "ROLLBACK")?;
        run(c, &format!("CREATE SCHEMA {schema} CREATE TABLE {table}"))?;
    }
    run(c, "COMMIT")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failure of `sqlstate` and `sqlcode`.
    fn failure(sqlstate: &str, sqlcode: i32) -> Failure {
        Failure {
            sqlcode,
            sqlstate: sqlstate.into(),
            message: sqlstate.into(),
            rule: None,
            position: None,
            active: false,
            diagnostics: None,
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3792. A serialization failure, a
    /// key's row made by two transactions at once and a row changed unseen
    /// are conflicts, to be run again. A connection lost as a commit is
    /// asked leaves its outcome unknown, and lost before it fails the
    /// transaction. Any other failure is as told.
    #[test]
    fn failures_are_conflicts_unknowns_or_as_told() {
        assert!(matches!(of(failure("40001", -911), false), RangeError::Conflict(_)));
        assert!(matches!(of(failure("23505", -803), false), RangeError::Conflict(_)));
        assert!(matches!(of(failure("57033", -911), false), RangeError::Conflict(_)));
        assert!(matches!(of(failure("08006", -919), true), RangeError::Unknown(_)));
        assert!(matches!(of(failure("08006", -919), false), RangeError::Failed(_)));
        assert!(matches!(of(failure("42601", -104), true), RangeError::Failed(_)));
    }

    /// Verifies: [EXTENSION] RULES.md D3792. A key or value is sent as a
    /// literal with its quotes doubled, and a count read back as text is
    /// its whole number, or 0 if none.
    #[test]
    fn literals_double_their_quotes_and_counts_read_as_numbers() {
        assert_eq!(quoted("o'k"), "'o''k'");
        assert_eq!(number(Some(&" 12 ".to_owned())), 12);
        assert_eq!(number(None), 0);
    }
}
