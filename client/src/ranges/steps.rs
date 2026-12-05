//! \[EXTENSION\] The steps of a transaction over ranges on one range, each
//! one SERIALIZABLE transaction of the range's database (RULES.md D3109).
//! A range's space is the table KV of the client's schema, a key's row
//! holding its committed value, written as `=` and the value or empty for
//! none, the timestamps of its write and of its latest read, and its
//! intent, a prepared write, if any. A transaction anchored on the range
//! has its record in TXNS, PENDING, COMMITTED or ABORTED, as P, C or A.
//! The keys the range holds are in BOUNDS (`ranges/bounds.rs`), and each
//! step looks there first, within its own transaction, so a step and a
//! move of its key's range are ordered by the certification of a
//! SERIALIZABLE commit (RULES.md D3612). A step on a key the range does
//! not hold, or on a record the range keeps no more, does nothing and
//! says where to go.
//!
//! ```sql
//! CREATE TABLE KV (K VARCHAR(1000) PRIMARY KEY, V VARCHAR(32000) NOT NULL,
//!   WTS BIGINT NOT NULL, RTS BIGINT NOT NULL, ITX VARCHAR(100),
//!   IV VARCHAR(32000), ITS BIGINT, IANCHOR BIGINT)
//! CREATE TABLE TXNS (TX VARCHAR(100) PRIMARY KEY, STATUS CHAR(1) NOT NULL,
//!   TS BIGINT NOT NULL, DEADLINE BIGINT NOT NULL)
//! ```

use std::net::TcpStream;

use super::bounds::{self, Placed};
use super::{RangeError, Result};
use crate::Failure;
use crate::connection::{Connection, Outcome};

/// \[EXTENSION\] The schema of a cluster's ranges' spaces, unless named.
pub const SCHEMA_DEFAULT: &str = "RANGES";

/// \[EXTENSION\] A transaction's status, as its record holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Neither committed nor aborted yet.
    Pending,
    /// Committed.
    Committed,
    /// Aborted, or never recorded.
    Aborted,
}

/// What a read of a key found.
pub(super) enum Read {
    /// Its value at the timestamp, and when it was written.
    Value(Option<String>, u64),
    /// It was written after the timestamp, at this one.
    Later(u64),
    /// Another transaction's intent stands at or before the timestamp:
    /// that transaction, and its anchor.
    Intent(String, u64),
}

/// What a preparation found.
pub(super) enum Prepared {
    /// Its intents are written.
    Done,
    /// A key was written at or after the timestamp, at this one.
    Later(u64),
    /// A key was read after the timestamp, at most at this one.
    ReadAt(u64),
    /// A key holds another transaction's intent: the key, that
    /// transaction and its anchor.
    Intent(String, String, u64),
}

/// The error of a link lost, the step's outcome unknown.
pub(super) fn lost(why: &str) -> RangeError {
    RangeError::Unknown(format!("[EXTENSION] RULES.md D3109: {why}"))
}

/// `failure` as a range's error: a serialization failure a conflict, a
/// connection's failure an unknown outcome.
fn of(failure: Failure) -> RangeError {
    // Two steps making one key's row at once is a conflict too.
    // A row another transaction changed unseen asks the step run again.
    if failure.sqlstate.starts_with("40") || failure.sqlstate.starts_with("23") || failure.sqlcode == -911_i32 {
        return RangeError::Conflict(failure.message);
    }
    if failure.sqlstate.starts_with("08") {
        return lost(&failure.message);
    }
    RangeError::Failed(failure)
}

/// `text` as an SQL character literal.
pub(super) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The rows `sql` gives, each its values as text.
pub(super) fn rows(c: &mut Connection<TcpStream>, sql: &str) -> Result<Vec<Vec<String>>> {
    match c.query(sql).map_err(of)? {
        Outcome::Rows { rows, .. } => Ok(rows.iter().map(|r| r.iter().map(ToString::to_string).collect()).collect()),
        Outcome::Done(_) => Ok(Vec::new()),
    }
}

/// Runs `sql`, giving nothing back.
pub(super) fn run(c: &mut Connection<TcpStream>, sql: &str) -> Result<()> {
    c.query(sql).map(drop).map_err(of)
}

/// Runs `step` as one transaction, committed if it gives its outcome and
/// `keep` says so of it, else rolled back.
pub(super) fn within<T>(
    c: &mut Connection<TcpStream>,
    keep: impl Fn(&T) -> bool,
    step: impl FnOnce(&mut Connection<TcpStream>) -> Result<T>,
) -> Result<T> {
    // A session's transactions are READ COMMITTED unless told, and a
    // step's read and its write must be one serializable act.
    run(c, "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")?;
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

/// Runs `step` as `within` does, once the range's bounds say it holds
/// each of `keys`, or the records of transactions if none are given; else
/// does nothing and says where to go (RULES.md D3612, D3613).
fn placed<T>(
    c: &mut Connection<TcpStream>,
    (schema, keys): (&str, Option<&[&str]>),
    keep: impl Fn(&T) -> bool,
    step: impl FnOnce(&mut Connection<TcpStream>) -> Result<T>,
) -> Result<Placed<T>> {
    let kept = |placed: &Placed<T>| match placed {
        Placed::Here(done, _) => keep(done),
        Placed::Away(_) => false,
    };
    within(c, kept, |c| {
        let held = bounds::of(c, schema)?;
        let spots: Vec<Option<&str>> = keys.map_or_else(|| vec![None], |keys| keys.iter().map(|key| Some(*key)).collect());
        for spot in spots {
            if let Some(away) = bounds::away(held.as_ref(), spot)? {
                return Ok(Placed::Away(away));
            }
        }
        step(c).map(|done| Placed::Here(done, held.and_then(|b| b.held())))
    })
}

/// The whole number `text` holds, 0 if none.
pub(super) fn number(text: Option<&String>) -> u64 {
    text.and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0)
}

/// The value a column of KV holds, none if empty.
fn value(text: Option<&String>) -> Option<String> {
    text.and_then(|t| t.strip_prefix('=')).map(str::to_owned)
}

/// \[EXTENSION\] Makes the schema's tables if they are not there, BOUNDS
/// among them, made beside a schema an earlier release made.
///
/// # Errors
///
/// As the definitions fail.
pub(super) fn define(c: &mut Connection<TcpStream>, schema: &str) -> Result<()> {
    let made = run(c, &format!("SELECT COUNT(*) FROM {schema}.TXNS")).is_ok();
    if made {
        run(c, "COMMIT")?;
        return bounds::define(c, schema);
    }
    run(c, "ROLLBACK")?;
    run(
        c,
        &format!(
            "CREATE SCHEMA {schema} CREATE TABLE KV (K VARCHAR(1000) PRIMARY KEY, V VARCHAR(32000) NOT NULL, \
             WTS BIGINT NOT NULL, RTS BIGINT NOT NULL, ITX VARCHAR(100), IV VARCHAR(32000), ITS BIGINT, IANCHOR BIGINT) \
             CREATE TABLE TXNS (TX VARCHAR(100) PRIMARY KEY, STATUS CHAR(1) NOT NULL, TS BIGINT NOT NULL, DEADLINE BIGINT NOT NULL)"
        ),
    )?;
    run(c, "COMMIT")?;
    bounds::define(c, schema)
}

/// The row of `key`: its value, write and read timestamps, intent's
/// transaction, timestamp and anchor.
fn key_row(c: &mut Connection<TcpStream>, schema: &str, key: &str) -> Result<Option<Vec<String>>> {
    let sql =
        format!("SELECT V, WTS, RTS, COALESCE(ITX, ''), COALESCE(ITS, 0), COALESCE(IANCHOR, 0) FROM {schema}.KV WHERE K = {}", quoted(key));
    Ok(rows(c, &sql)?.into_iter().next())
}

/// Reads `key` at `at` for transaction `me`, as the module's
/// documentation tells. Its own intent is let be.
pub(super) fn read(c: &mut Connection<TcpStream>, schema: &str, key: &str, (me, at): (&str, u64)) -> Result<Placed<Read>> {
    placed(
        c,
        (schema, Some(std::slice::from_ref(&key))),
        |read| matches!(read, Read::Value(..)),
        |c| {
            let Some(row) = key_row(c, schema, key)? else {
                run(c, &format!("INSERT INTO {schema}.KV (K, V, WTS, RTS) VALUES ({}, '', 0, {at})", quoted(key)))?;
                return Ok(Read::Value(None, 0));
            };
            let (written, read, tx, its) =
                (number(row.get(1)), number(row.get(2)), row.get(3).cloned().unwrap_or_default(), number(row.get(4)));
            if !tx.is_empty() && tx != me && its <= at {
                return Ok(Read::Intent(tx, number(row.get(5))));
            }
            if written > at {
                return Ok(Read::Later(written));
            }
            if read < at {
                run(c, &format!("UPDATE {schema}.KV SET RTS = {at} WHERE K = {}", quoted(key)))?;
            }
            Ok(Read::Value(value(row.first()), written))
        },
    )
}

/// Prepares `writes` as transaction `tx` at `at` anchored on `anchor`, as
/// the module's documentation tells.
pub(super) fn prepare(
    c: &mut Connection<TcpStream>,
    schema: &str,
    writes: &[(&str, &str)],
    (tx, at, anchor): (&str, u64, u64),
) -> Result<Placed<Prepared>> {
    let keys: Vec<&str> = writes.iter().map(|&(key, _)| key).collect();
    placed(
        c,
        (schema, Some(keys.as_slice())),
        |prepared| matches!(prepared, Prepared::Done),
        |c| {
            let mut read_after = None;
            for &(key, written) in writes {
                let intent = format!("ITX = {}, IV = {}, ITS = {at}, IANCHOR = {anchor}", quoted(tx), quoted(&format!("={written}")));
                let Some(row) = key_row(c, schema, key)? else {
                    let new = format!("INSERT INTO {schema}.KV (K, V, WTS, RTS) VALUES ({}, '', 0, 0)", quoted(key));
                    run(c, &new)?;
                    run(c, &format!("UPDATE {schema}.KV SET {intent} WHERE K = {}", quoted(key)))?;
                    continue;
                };
                let theirs = row.get(3).cloned().unwrap_or_default();
                if !theirs.is_empty() && theirs != tx {
                    return Ok(Prepared::Intent(key.to_owned(), theirs, number(row.get(5))));
                }
                let (wts, rts) = (number(row.get(1)), number(row.get(2)));
                if wts >= at {
                    return Ok(Prepared::Later(wts));
                }
                if rts > at {
                    read_after = read_after.max(Some(rts));
                    continue;
                }
                run(c, &format!("UPDATE {schema}.KV SET {intent} WHERE K = {}", quoted(key)))?;
            }
            Ok(read_after.map_or(Prepared::Done, Prepared::ReadAt))
        },
    )
}

/// Records transaction `tx` PENDING at `at` until `deadline`.
pub(super) fn record(c: &mut Connection<TcpStream>, schema: &str, tx: &str, (at, deadline): (u64, u64)) -> Result<Placed<()>> {
    placed(c, (schema, None), |()| true, |c| run(c, &format!("INSERT INTO {schema}.TXNS VALUES ({}, 'P', {at}, {deadline})", quoted(tx))))
}

/// The status of `tx`'s record, and its deadline.
fn record_of(c: &mut Connection<TcpStream>, schema: &str, tx: &str) -> Result<Option<(Status, u64)>> {
    let found = rows(c, &format!("SELECT STATUS, DEADLINE FROM {schema}.TXNS WHERE TX = {}", quoted(tx)))?;
    Ok(found.first().map(|row| {
        let status = match row.first().map(|s| s.trim()) {
            Some("P") => Status::Pending,
            Some("C") => Status::Committed,
            Some(_) | None => Status::Aborted,
        };
        (status, number(row.get(1)))
    }))
}

/// Commits `tx` at `at` if it is PENDING, and gives its status then.
pub(super) fn decide(c: &mut Connection<TcpStream>, schema: &str, tx: &str, at: u64) -> Result<Placed<Status>> {
    placed(
        c,
        (schema, None),
        |_| true,
        |c| match record_of(c, schema, tx)? {
            Some((Status::Pending, _)) => {
                run(c, &format!("UPDATE {schema}.TXNS SET STATUS = 'C', TS = {at} WHERE TX = {}", quoted(tx)))?;
                Ok(Status::Committed)
            }
            Some((Status::Committed, _)) => Ok(Status::Committed),
            Some((Status::Aborted, _)) | None => Ok(Status::Aborted),
        },
    )
}

/// The status of `tx`, changing nothing.
pub(super) fn status(c: &mut Connection<TcpStream>, schema: &str, tx: &str) -> Result<Placed<Status>> {
    placed(c, (schema, None), |_| true, |c| Ok(record_of(c, schema, tx)?.map_or(Status::Aborted, |(status, _)| status)))
}

/// The status of `tx`, aborted first if PENDING past its deadline at
/// `now`, or recorded ABORTED if it has no record, so none is made after.
pub(super) fn expire(c: &mut Connection<TcpStream>, schema: &str, tx: &str, now: u64) -> Result<Placed<Status>> {
    placed(
        c,
        (schema, None),
        |_| true,
        |c| match record_of(c, schema, tx)? {
            Some((Status::Pending, deadline)) => {
                if deadline >= now {
                    return Ok(Status::Pending);
                }
                run(c, &format!("UPDATE {schema}.TXNS SET STATUS = 'A' WHERE TX = {}", quoted(tx)))?;
                Ok(Status::Aborted)
            }
            Some((Status::Committed, _)) => Ok(Status::Committed),
            Some((Status::Aborted, _)) => Ok(Status::Aborted),
            None => {
                run(c, &format!("INSERT INTO {schema}.TXNS VALUES ({}, 'A', 0, 0)", quoted(tx)))?;
                Ok(Status::Aborted)
            }
        },
    )
}

/// Aborts `tx` if it is PENDING.
pub(super) fn abort(c: &mut Connection<TcpStream>, schema: &str, tx: &str) -> Result<Placed<()>> {
    placed(
        c,
        (schema, None),
        |()| true,
        |c| run(c, &format!("UPDATE {schema}.TXNS SET STATUS = 'A' WHERE TX = {} AND STATUS = 'P'", quoted(tx))),
    )
}

/// Resolves `tx`'s intent on `key`: applied if `committed`, else cleared.
pub(super) fn settle(c: &mut Connection<TcpStream>, schema: &str, key: &str, (tx, committed): (&str, bool)) -> Result<Placed<()>> {
    let applied = if committed { "V = IV, WTS = ITS, " } else { "" };
    let sql = format!(
        "UPDATE {schema}.KV SET {applied}ITX = NULL, IV = NULL, ITS = NULL, IANCHOR = NULL WHERE K = {} AND ITX = {}",
        quoted(key),
        quoted(tx)
    );
    placed(c, (schema, Some(std::slice::from_ref(&key))), |()| true, |c| run(c, &sql))
}

/// Finds whether the range holds `key`, changing nothing.
pub(super) fn locate(c: &mut Connection<TcpStream>, schema: &str, key: &str) -> Result<Placed<()>> {
    placed(c, (schema, Some(std::slice::from_ref(&key))), |()| false, |_| Ok(()))
}
