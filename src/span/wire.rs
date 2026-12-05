//! \[EXTENSION\] (RULES.md D3788) The messages of a branch between the node
//! running a transaction over ranges and the writer of one of its ranges,
//! version 1 of the range link. Each is a kind, then its body. Integers
//! are little-endian. Strings and bytes are a length u32, then them. Rows
//! are as `value/codec.rs` writes them, and an error as a part's done
//! message carries it (`parts/wire.rs`).
//!
//! ```text
//! to the branch:
//!   open (1):     name bytes | authorization identifier | role u8, 1 then
//!                 its name | level u8 (1 READ UNCOMMITTED, 2 READ
//!                 COMMITTED, 3 REPEATABLE READ, 4 SERIALIZABLE) | seen u64
//!   scan (2):     fragment bytes
//!   get (3):      table (schema, name) | keys (count u32, each a row)
//!   write (4):    table | changes (count u32, each: 1 then a row
//!                 inserted, 2 then a key and its row's new values, 3 then
//!                 a key deleted)
//!   mark (5)
//!   undo (6)
//!   prepare (7):  seen u64
//!   commit (8):   global u64, 0 for a branch not prepared
//!   abort (9)
//! from the branch:
//!   opened (20)
//!   rows (21):    rows (count u32, each a row)
//!   done (22):    count u64
//!   prepared (23): time u64
//!   failed (24):  the error
//! ```
//!
//! A branch answers each message to it, but mark, with one message, and a
//! scan or a get with rows messages before its done, which counts them. A
//! write's done counts the rows it changed, a key it finds no row of
//! changing none. Each answer that can carry the writer's hybrid clock
//! reading does so through the prepare time alone, and every message to
//! the branch that begins or ends it carries what the asking node's clock
//! saw (RULES.md D3779).

#[cfg(test)]
mod tests;

use crate::ast::IsolationLevel;
use crate::bytes::{Put, Reader, count_of};
use crate::catalog::QualifiedName;
use crate::error::{Result, SqlError};
use crate::parts::wire::{failure, optional, put_failure, put_optional};
use crate::storage::Row;
use crate::value::codec::{put_row, row};
use crate::value::types::TypeRegistry;

// The kinds of message. They are listed again in the registry of the
// links' first bytes (`turborel-replication`'s `capabilities.rs`, RULES.md
// D1680), which a new kind is taken in.
/// \[EXTENSION\] OPEN.
pub const OPEN: u8 = 1;
/// \[EXTENSION\] SCAN.
pub const SCAN: u8 = 2;
/// \[EXTENSION\] GET.
pub const GET: u8 = 3;
/// \[EXTENSION\] WRITE.
pub const WRITE: u8 = 4;
/// \[EXTENSION\] MARK.
pub const MARK: u8 = 5;
/// \[EXTENSION\] UNDO.
pub const UNDO: u8 = 6;
/// \[EXTENSION\] PREPARE.
pub const PREPARE: u8 = 7;
/// \[EXTENSION\] COMMIT.
pub const COMMIT: u8 = 8;
/// \[EXTENSION\] ABORT.
pub const ABORT: u8 = 9;
/// \[EXTENSION\] OPENED.
pub const OPENED: u8 = 20;
/// \[EXTENSION\] ROWS.
pub const ROWS: u8 = 21;
/// \[EXTENSION\] DONE.
pub const DONE: u8 = 22;
/// \[EXTENSION\] PREPARED.
pub const PREPARED: u8 = 23;
/// \[EXTENSION\] FAILED.
pub const FAILED: u8 = 24;

/// What a message is called in an error about it.
const WHAT: &str = "message of a branch";

/// \[EXTENSION\] What begins a branch on a range's writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    /// The branch's name, its transaction's, the same on every range.
    pub name: Vec<u8>,
    /// The authorization identifier it runs as.
    pub auth: String,
    /// The current role it runs with, if any.
    pub role: Option<String>,
    /// Its transaction's isolation level.
    pub level: IsolationLevel,
    /// The asking node's hybrid clock reading.
    pub seen: u64,
}

/// \[EXTENSION\] A change a write makes to a row found by its primary key.
#[derive(Debug, Clone)]
pub enum Change {
    /// A row inserted.
    Insert(Row),
    /// The row of a key, given new values, its key's own among them.
    Update(Row, Row),
    /// The row of a key, deleted.
    Delete(Row),
}

/// \[EXTENSION\] A message of a branch.
#[derive(Debug, Clone)]
pub enum Message {
    /// Begins the branch.
    Open(Open),
    /// Runs a fragment of a plan (`spread/fragment.rs`) in the branch.
    Scan(Vec<u8>),
    /// The rows of a table of these primary keys, each found once.
    Get(QualifiedName, Vec<Row>),
    /// Changes rows of a table.
    Write(QualifiedName, Vec<Change>),
    /// A statement begins: what it does on the branch is undone together.
    Mark,
    /// The statement failed: what it did since its mark is undone.
    Undo,
    /// Prepares the branch, the asking node's clock reading given.
    Prepare(u64),
    /// Ends the branch committed, at this global timestamp if prepared.
    Commit(u64),
    /// Ends the branch rolled back.
    Abort,
    /// The branch began.
    Opened,
    /// Rows of a scan or a get, in order.
    Rows(Vec<Row>),
    /// A message done, and what it counted.
    Done(u64),
    /// The branch prepared at this hybrid time.
    Prepared(u64),
    /// A message failed.
    Failed(SqlError),
}

/// The byte of `level`.
const fn level_byte(level: IsolationLevel) -> u8 {
    match level {
        IsolationLevel::ReadUncommitted => 1,
        IsolationLevel::ReadCommitted => 2,
        IsolationLevel::RepeatableRead => 3,
        IsolationLevel::Serializable => 4,
    }
}

impl Message {
    /// Its bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Message::Open(open) => {
                out.put_u8(OPEN);
                out.put_bytes(&open.name);
                out.put_str(&open.auth);
                put_optional(&mut out, open.role.as_deref());
                out.put_u8(level_byte(open.level));
                out.put_u64(open.seen);
            }
            Message::Scan(fragment) => {
                out.put_u8(SCAN);
                out.put_bytes(fragment);
            }
            Message::Get(table, keys) => {
                out.put_u8(GET);
                put_table(&mut out, table);
                put_rows(&mut out, keys);
            }
            Message::Write(table, changes) => {
                out.put_u8(WRITE);
                put_table(&mut out, table);
                out.put_u32(count_of(changes.len()));
                for change in changes {
                    put_change(&mut out, change);
                }
            }
            Message::Mark => out.put_u8(MARK),
            Message::Undo => out.put_u8(UNDO),
            Message::Prepare(seen) => put_number(&mut out, PREPARE, *seen),
            Message::Commit(global) => put_number(&mut out, COMMIT, *global),
            Message::Abort => out.put_u8(ABORT),
            Message::Opened => out.put_u8(OPENED),
            Message::Rows(rows) => {
                out.put_u8(ROWS);
                put_rows(&mut out, rows);
            }
            Message::Done(count) => put_number(&mut out, DONE, *count),
            Message::Prepared(time) => put_number(&mut out, PREPARED, *time),
            Message::Failed(e) => {
                out.put_u8(FAILED);
                put_failure(&mut out, Some(e));
            }
        }
        out
    }

    /// The message `bytes` hold, the kind of each value of its rows beyond
    /// the standard found among `types` (RULES.md D1608).
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if they are malformed.
    pub fn decode(bytes: &[u8], types: &TypeRegistry) -> Result<Message> {
        let mut r = Reader::received(bytes, WHAT).with_types(types);
        let message = match r.u8()? {
            OPEN => Message::Open(open(&mut r)?),
            SCAN => Message::Scan(r.bytes()?.to_vec()),
            GET => Message::Get(table(&mut r)?, rows(&mut r)?),
            WRITE => {
                let table = table(&mut r)?;
                let count = r.u32()?;
                Message::Write(table, (0..count).map(|_| change(&mut r)).collect::<Result<_>>()?)
            }
            MARK => Message::Mark,
            UNDO => Message::Undo,
            PREPARE => Message::Prepare(r.u64()?),
            COMMIT => Message::Commit(r.u64()?),
            ABORT => Message::Abort,
            OPENED => Message::Opened,
            ROWS => Message::Rows(rows(&mut r)?),
            DONE => Message::Done(r.u64()?),
            PREPARED => Message::Prepared(r.u64()?),
            FAILED => Message::Failed(failure(&mut r)?.ok_or_else(|| r.corrupt("a failure with no error"))?),
            other => return Err(r.corrupt(&format!("no message is of kind {other}"))),
        };
        r.finish()?;
        Ok(message)
    }
}

/// Writes `kind`, then `n`.
fn put_number(out: &mut Vec<u8>, kind: u8, n: u64) {
    out.put_u8(kind);
    out.put_u64(n);
}

/// Writes `table`, its schema's name and its own.
fn put_table(out: &mut Vec<u8>, table: &QualifiedName) {
    out.put_str(&table.auth);
    out.put_str(&table.ident);
}

/// The table `put_table` wrote.
fn table(r: &mut Reader<'_>) -> Result<QualifiedName> {
    Ok(QualifiedName { auth: r.str()?, ident: r.str()? })
}

/// Writes `rows`, their count first.
fn put_rows(out: &mut Vec<u8>, rows: &[Row]) {
    out.put_u32(count_of(rows.len()));
    for r in rows {
        put_row(out, r);
    }
}

/// The rows `put_rows` wrote.
fn rows(r: &mut Reader<'_>) -> Result<Vec<Row>> {
    let count = r.u32()?;
    (0..count).map(|_| row(r)).collect()
}

/// Writes `change`.
fn put_change(out: &mut Vec<u8>, change: &Change) {
    match change {
        Change::Insert(new) => {
            out.put_u8(1);
            put_row(out, new);
        }
        Change::Update(key, new) => {
            out.put_u8(2);
            put_row(out, key);
            put_row(out, new);
        }
        Change::Delete(key) => {
            out.put_u8(3);
            put_row(out, key);
        }
    }
}

/// The change `put_change` wrote.
fn change(r: &mut Reader<'_>) -> Result<Change> {
    match r.u8()? {
        1 => Ok(Change::Insert(row(r)?)),
        2 => Ok(Change::Update(row(r)?, row(r)?)),
        3 => Ok(Change::Delete(row(r)?)),
        other => Err(r.corrupt(&format!("no change is of kind {other}"))),
    }
}

/// An open message's body.
fn open(r: &mut Reader<'_>) -> Result<Open> {
    let (name, auth) = (r.bytes()?.to_vec(), r.str()?);
    let role = optional(r)?;
    let level = match r.u8()? {
        1 => IsolationLevel::ReadUncommitted,
        2 => IsolationLevel::ReadCommitted,
        3 => IsolationLevel::RepeatableRead,
        4 => IsolationLevel::Serializable,
        other => return Err(r.corrupt(&format!("no isolation level is {other}"))),
    };
    Ok(Open { name, auth, role, level, seen: r.u64()? })
}
