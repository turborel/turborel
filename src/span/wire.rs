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
//!   scan (2):     span tag u64 | keys | fragment bytes | runtime
//!                 filters bytes, empty for none
//!   get (3):      table (schema, name) | keys (count u32, each a row)
//!   write (4):    table | changes (count u32, each: 1 then a row
//!                 inserted, 2 then a key and its row's new values, 3 then
//!                 a key deleted, 4 then a row id and its row's new
//!                 values, 5 then a row id deleted, 6 then the id the
//!                 asking node names it by and a row inserted)
//!   mark (5)
//!   undo (6)
//!   prepare (7):  seen u64 | the transaction's other ranges but the
//!                 anchor (count u32, each u64)
//!   commit (8):   global u64, 0 for a branch not prepared
//!   abort (9)
//!   fetch (10):   table | row ids (count u32, each u64)
//!   savepoints (11): ids (count u32, each u64)
//!   rollback to (12): id u64
//!   outcome (13): name bytes | the asking range u64
//!   define (14):  text | default schema | u8 1 if it runs outside a
//!                 transaction, else 0 | span tags (count u32, each a
//!                 table and its tag u64)
//!   hand (15):    what a hand-off asks (`wire/hand.rs`)
//!   match (18):   table | keys | columns (count u32, each u32) | values
//!                 a row
//!   next (19):    sequence generator (schema, name) | values u64
//!   prepared? (33): name bytes | the asking range u64
//! from the branch:
//!   opened (20)
//!   rows (21):    rows (count u32, each a row)
//!   done (22):    count u64
//!   prepared (23): time u64
//!   failed (24):  the error
//!   away (25):    below u64 | above u64 | the keys it holds
//!   decided (26): u8 1 then the global timestamp u64 for committed, 2
//!                 for rolled back, 3 for not yet decided
//!   defined (27): below u64 | above u64 | peer u64 (RULES.md D4242)
//!   handed (28):  bytes a hand-off asked for
//!   refused (34)
//! keys:           the least, bytes | the one past the last, u8 1 then its
//!                 bytes, or 0 for none
//! ```
//!
//! A branch answers each message to it, but mark and savepoints, with one
//! message, and a scan, a get or a fetch with rows messages before its
//! done, which counts them. A fetch's rows are one a row id asked, in order, a row of no
//! values for one it finds no row of. A write's done counts the rows it
//! changed, a key it finds no row of changing none. A row id is a branch's
//! own (`span/remote.rs`). A write of a key the range does not hold
//! changes nothing and answers away, naming the keys the range holds and
//! the ranges toward lower and higher keys, or its peer both ways while
//! keys move to or from it (RULES.md D3772). The writer's hybrid clock
//! reading reaches the asking node through the prepare time alone, and
//! the asking node's reaches the writer through open and prepare, the
//! messages after which the branch takes a time (RULES.md D3779).
//!
//! An outcome opens a link of its own, with no open before it. A branch
//! prepared whose link was lost sends it to its transaction's anchor
//! range, the one its name begins with, which answers decided (RULES.md
//! D3777). A next opens a link of its own too, and is answered with a
//! rows message of one row, the values given, then done (RULES.md D3787).
//! A prepared? opens one as well, sent to a fellow branch's range while
//! the anchor cannot be reached, answered prepared, decided or refused
//! (`wire/fellows.rs`, RULES.md D4251).

mod constrained;
mod define;
mod fellows;
mod hand;
mod rows;
#[cfg(test)]
mod tests;

pub use constrained::Matched;
pub use define::Define;
pub use hand::Hand;
pub use rows::RowsOut;
use rows::{put_rows, rows};

use super::bounds::{keys, put_keys};
use super::keys::Interval;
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
/// \[EXTENSION\] FETCH.
pub const FETCH: u8 = 10;
/// \[EXTENSION\] SAVEPOINTS.
pub const SAVEPOINTS: u8 = 11;
/// \[EXTENSION\] ROLLBACK TO.
pub const ROLLBACK_TO: u8 = 12;
/// \[EXTENSION\] OUTCOME.
pub const OUTCOME: u8 = 13;
/// \[EXTENSION\] DEFINE.
pub const DEFINE: u8 = 14;
/// \[EXTENSION\] HAND (`wire/hand.rs`, RULES.md D3789).
pub const HAND: u8 = 15;
/// \[EXTENSION\] MATCH.
pub const MATCH: u8 = 18;
/// \[EXTENSION\] NEXT.
pub const NEXT: u8 = 19;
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
/// \[EXTENSION\] AWAY.
pub const AWAY: u8 = 25;
/// \[EXTENSION\] DECIDED.
pub const DECIDED: u8 = 26;
/// \[EXTENSION\] DEFINED.
pub const DEFINED: u8 = 27;
/// \[EXTENSION\] HANDED (`wire/hand.rs`, RULES.md D3789).
pub const HANDED: u8 = 28;
/// \[EXTENSION\] PREPARED?.
pub const ASK_PREPARED: u8 = 33;
/// \[EXTENSION\] REFUSED.
pub const REFUSED: u8 = 34;
/// \[EXTENSION\] LEARNED? (RULES.md D4299).
pub const ASK_LEARNED: u8 = 35;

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
    /// The row of a row id, given new values.
    UpdateId(u64, Row),
    /// The row of a row id, deleted.
    DeleteId(u64),
    /// A row inserted, which later changes name by this id.
    InsertId(u64, Row),
}

/// \[EXTENSION\] A piece of a read of a table spanning ranges (RULES.md
/// D3774): the part of the read's plan over that table, which reads the
/// keys of an interval. A range holding no part of them, or not all, runs
/// nothing and answers away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// The table's span tag, the same on every range.
    pub tag: u64,
    /// The keys the piece reads.
    pub keys: Interval,
    /// The part's bytes.
    pub fragment: Vec<u8>,
    /// The runtime filters its rows are judged by before they are sent,
    /// of the columns of a row of its table, empty if none
    /// (`exec/table/runtime/shipped.rs`).
    pub told: Vec<u8>,
}

/// \[EXTENSION\] What the anchor range of a transaction over ranges
/// answers of its decision (RULES.md D3777).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// It committed at this global timestamp.
    Committed(u64),
    /// It rolled back, or is presumed to have, as no record of it is kept.
    Aborted,
    /// It is not yet decided.
    Undecided,
}

/// \[EXTENSION\] A message of a branch.
#[derive(Debug, Clone)]
pub enum Message {
    /// Begins the branch.
    Open(Open),
    /// Runs a fragment of a plan (`spread/fragment.rs`) in the branch.
    Scan(Scan),
    /// The rows of a table of these primary keys, each found once.
    Get(QualifiedName, Vec<Row>),
    /// Changes rows of a table.
    Write(QualifiedName, Vec<Change>),
    /// A statement begins: what it does on the branch is undone together.
    Mark,
    /// The statement failed: what it did since its mark is undone.
    Undo,
    /// Prepares the branch, the asking node's clock reading and the
    /// transaction's ranges but the anchor given.
    Prepare(u64, Vec<u64>),
    /// Ends the branch committed, at this global timestamp if prepared.
    Commit(u64),
    /// Ends the branch rolled back.
    Abort,
    /// The rows of a table of these row ids.
    Fetch(QualifiedName, Vec<u64>),
    /// The transaction's savepoints, oldest first, by the ids the asking
    /// node gave them: those the branch has not are taken now, and those
    /// it has that are not listed are released. No answer is sent.
    Savepoints(Vec<u64>),
    /// What the branch did since the savepoint of this id is undone, and
    /// those after it released. A savepoint it has not is one it did
    /// nothing since.
    RollbackTo(u64),
    /// Asks the decision of the transaction of this name, for a branch on
    /// this range.
    Outcome(Vec<u8>, u64),
    /// Runs a definition on the branch (RULES.md D3786).
    Define(Define),
    /// The rows of a table among the keys of an interval whose columns
    /// equal values, as a constraint's check reads them (RULES.md D3785).
    Match(Matched),
    /// The next values of a sequence generator, this many, which the
    /// range its tag's key lies on gives (RULES.md D3787).
    Next(QualifiedName, u64),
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
    /// A write's key is not the range's: the ranges toward lower and
    /// higher keys, and the keys the range holds.
    Away(u64, u64, Interval),
    /// The decision an outcome asked.
    Decided(Decision),
    /// A definition ran, and these are the ranges next below and above the
    /// branch's and the range keys move to or from as it hands them, its
    /// peer (RULES.md D4242).
    Defined(u64, u64, u64),
    /// What a hand-off asks (RULES.md D3789).
    Hand(Hand),
    /// What a hand-off asked for, as bytes.
    Handed(Vec<u8>),
    /// Asks whether the branch of the transaction of this name is
    /// prepared, for a fellow branch on this range.
    AskPrepared(Vec<u8>, u64),
    /// The branch asked was not prepared, and now never will be.
    Refused,
    /// Asks whether the branch of the transaction of this name, whose
    /// decision its anchor keeps, learned it, answered DONE 1 if it did
    /// and DONE 0 if not yet (RULES.md D4299).
    AskLearned(Vec<u8>),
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
            Message::Open(open) => put_open(&mut out, open),
            Message::Scan(scan) => put_scan(&mut out, scan),
            Message::Get(table, keys) => {
                out.put_u8(GET);
                put_table(&mut out, table);
                put_rows(&mut out, keys);
            }
            Message::Write(table, changes) => return write_bytes(table, changes.iter()),
            Message::Mark => out.put_u8(MARK),
            Message::Undo => out.put_u8(UNDO),
            asked @ (Message::Prepare(..) | Message::AskPrepared(..) | Message::Refused | Message::AskLearned(_)) => {
                fellows::put(&mut out, asked);
            }
            Message::Commit(global) => put_number(&mut out, COMMIT, *global),
            Message::Abort => out.put_u8(ABORT),
            Message::Savepoints(ids) => {
                out.put_u8(SAVEPOINTS);
                put_ids(&mut out, ids);
            }
            Message::RollbackTo(id) => put_number(&mut out, ROLLBACK_TO, *id),
            Message::Outcome(name, range) => put_outcome(&mut out, name, *range),
            Message::Decided(decision) => put_decision(&mut out, decision),
            defining @ (Message::Define(_) | Message::Defined(..)) => define::put(&mut out, defining),
            Message::Hand(asked) => hand::put_hand(&mut out, asked),
            Message::Handed(bytes) => hand::put_handed(&mut out, bytes),
            asked @ (Message::Match(_) | Message::Next(..)) => constrained::put(&mut out, asked),
            Message::Fetch(table, ids) => {
                out.put_u8(FETCH);
                put_table(&mut out, table);
                put_ids(&mut out, ids);
            }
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
            Message::Away(below, above, keys) => put_away(&mut out, (*below, *above), keys),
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
            SCAN => {
                let (tag, keys) = (r.u64()?, keys(&mut r)?);
                let fragment = r.bytes()?.to_vec();
                Message::Scan(Scan { tag, keys, fragment, told: r.bytes()?.to_vec() })
            }
            GET => Message::Get(table(&mut r)?, rows(&mut r)?),
            WRITE => {
                let table = table(&mut r)?;
                let count = r.u32()?;
                Message::Write(table, (0..count).map(|_| change(&mut r)).collect::<Result<_>>()?)
            }
            MARK => Message::Mark,
            UNDO => Message::Undo,
            kind @ (PREPARE | ASK_PREPARED | REFUSED | ASK_LEARNED) => fellows::message(kind, &mut r)?,
            COMMIT => Message::Commit(r.u64()?),
            ABORT => Message::Abort,
            SAVEPOINTS => {
                let count = r.u32()?;
                Message::Savepoints((0..count).map(|_| r.u64()).collect::<Result<_>>()?)
            }
            ROLLBACK_TO => Message::RollbackTo(r.u64()?),
            OUTCOME => Message::Outcome(r.bytes()?.to_vec(), r.u64()?),
            HAND => Message::Hand(hand::hand(&mut r)?),
            HANDED => Message::Handed(r.bytes()?.to_vec()),
            kind @ (DEFINE | DEFINED) => define::message(kind, &mut r)?,
            kind @ (MATCH | NEXT) => constrained::message(kind, &mut r)?,
            DECIDED => Message::Decided(decision(&mut r)?),
            FETCH => {
                let table = table(&mut r)?;
                let count = r.u32()?;
                Message::Fetch(table, (0..count).map(|_| r.u64()).collect::<Result<_>>()?)
            }
            OPENED => Message::Opened,
            ROWS => Message::Rows(rows(&mut r)?),
            DONE => Message::Done(r.u64()?),
            PREPARED => Message::Prepared(r.u64()?),
            FAILED => Message::Failed(failure(&mut r)?.ok_or_else(|| r.corrupt("a failure with no error"))?),
            AWAY => {
                let (below, above) = (r.u64()?, r.u64()?);
                Message::Away(below, above, keys(&mut r)?)
            }
            other => return Err(r.corrupt(&format!("no message is of kind {other}"))),
        };
        r.finish()?;
        Ok(message)
    }
}

/// \[EXTENSION\] The bytes of a write of `changes` to `table`, as
/// `Message::Write` encodes, made from the changes where they are held.
pub fn write_bytes<'c>(table: &QualifiedName, changes: impl ExactSizeIterator<Item = &'c Change>) -> Vec<u8> {
    let mut out = vec![WRITE];
    put_table(&mut out, table);
    out.put_u32(count_of(changes.len()));
    for change in changes {
        put_change(&mut out, change);
    }
    out
}

/// \[EXTENSION\] The bytes of a write of `count` changes of `table`,
/// `changes` the bytes `put_change` wrote of them, one after another.
pub fn write_encoded(table: &QualifiedName, count: usize, changes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(changes.len().saturating_add(64));
    out.push(WRITE);
    put_table(&mut out, table);
    out.put_u32(count_of(count));
    out.extend_from_slice(changes);
    out
}

/// Writes an open message.
fn put_open(out: &mut Vec<u8>, open: &Open) {
    out.put_u8(OPEN);
    put_open_body(out, open);
}

/// Writes an open message's body.
fn put_open_body(out: &mut Vec<u8>, open: &Open) {
    out.put_bytes(&open.name);
    out.put_str(&open.auth);
    put_optional(out, open.role.as_deref());
    out.put_u8(level_byte(open.level));
    out.put_u64(open.seen);
}

/// Writes a scan message.
fn put_scan(out: &mut Vec<u8>, scan: &Scan) {
    put_number(out, SCAN, scan.tag);
    put_keys(out, &scan.keys);
    out.put_bytes(&scan.fragment);
    out.put_bytes(&scan.told);
}

/// Writes a decided message: its decision's mark, 1 committed with its
/// global timestamp after, 2 aborted, 3 undecided.
fn put_decision(out: &mut Vec<u8>, decision: &Decision) {
    out.put_u8(DECIDED);
    match decision {
        Decision::Committed(global) => put_number(out, 1, *global),
        Decision::Aborted => out.put_u8(2),
        Decision::Undecided => out.put_u8(3),
    }
}

/// The decision `put_decision` wrote, after its kind.
fn decision(r: &mut Reader<'_>) -> Result<Decision> {
    Ok(match r.u8()? {
        1 => Decision::Committed(r.u64()?),
        2 => Decision::Aborted,
        3 => Decision::Undecided,
        other => return Err(r.corrupt(&format!("no decision is marked {other}"))),
    })
}

/// Writes an outcome asked of the transaction `name` by range `range`.
fn put_outcome(out: &mut Vec<u8>, name: &[u8], range: u64) {
    out.put_u8(OUTCOME);
    out.put_bytes(name);
    out.put_u64(range);
}

/// Writes `ids`, savepoints' or rows', after their count.
fn put_ids(out: &mut Vec<u8>, ids: &[u64]) {
    out.put_u32(count_of(ids.len()));
    for id in ids {
        out.put_u64(*id);
    }
}

/// Writes an away message, of the ranges below and above and the keys
/// the range holds.
fn put_away(out: &mut Vec<u8>, (below, above): (u64, u64), keys: &Interval) {
    put_number(out, AWAY, below);
    out.put_u64(above);
    put_keys(out, keys);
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

/// \[EXTENSION\] Writes `change` as a write carries it.
pub fn put_change(out: &mut Vec<u8>, change: &Change) {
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
        Change::UpdateId(id, new) => {
            out.put_u8(4);
            out.put_u64(*id);
            put_row(out, new);
        }
        Change::DeleteId(id) => {
            out.put_u8(5);
            out.put_u64(*id);
        }
        Change::InsertId(id, new) => {
            out.put_u8(6);
            out.put_u64(*id);
            put_row(out, new);
        }
    }
}

/// The change `put_change` wrote.
fn change(r: &mut Reader<'_>) -> Result<Change> {
    match r.u8()? {
        1 => Ok(Change::Insert(row(r)?)),
        2 => Ok(Change::Update(row(r)?, row(r)?)),
        3 => Ok(Change::Delete(row(r)?)),
        4 => Ok(Change::UpdateId(r.u64()?, row(r)?)),
        5 => Ok(Change::DeleteId(r.u64()?)),
        6 => Ok(Change::InsertId(r.u64()?, row(r)?)),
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
