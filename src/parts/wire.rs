//! \[EXTENSION\] (RULES.md D1515) The messages of a part between the node
//! gathering it and a member running some of its morsels, within version 1
//! of the replication link's protocol. Each is a kind, then its body.
//! Integers are little-endian. Strings and bytes are a length u32, then
//! them. Rows and values are as `value/codec.rs` writes them, each large
//! object held whole in its row, as no member reads another's stores. A
//! row's value of a kind beyond the standard is read among the gathering
//! database's kinds (`Message::decode_with`, RULES.md D1608).
//!
//! ```text
//! to the member:
//!   open (1):     snapshot u64 | position u64 | authorization identifier |
//!                 role u8, 1 then its name | workers u32 |
//!                 morsels (count u32, each u32) | fragment bytes
//!   release (2):  morsel u32
//! from the member:
//!   opened (3):   workers u32
//!   declined (4): why
//!   started (5):  morsel u32
//!   rows (6):     morsel u32 | rows (count u32, each a row)
//!   done (7):     morsel u32 | counts (count u32, each u64) | tally u8,
//!                 1 then held u64 | taken u64 | failed u8, 1 then
//!                 SQLCODE i32 as u32 | SQLSTATE, empty for its code's |
//!                 rule, empty for none | message
//! ```
//!
//! A morsel's rows may take several rows messages, and end with its done
//! message, which carries what its counted steps counted (RULES.md D378),
//! then the rows the part's scans read on the member so far (RULES.md
//! D2645) and the CPU time the morsel took there if known (RULES.md
//! D3579), the tally of a morsel of a nearest read in rounds (RULES.md
//! D1580), and the error it ended with, if it failed. A member runs no morsel more
//! than twice its threads past the ones the gathering node released.

use crate::bytes::{Put, Reader, count_of};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::storage::{Row, Tally};
use crate::value::codec::{put_row, row};
use crate::value::types::TypeRegistry;

// The kinds of message. They are listed again in the registry of the
// links' first bytes (`turborel-replication`'s `capabilities.rs`, RULES.md
// D1680), which a new kind is taken in.
/// \[EXTENSION\] OPEN.
pub const OPEN: u8 = 1;
/// \[EXTENSION\] RELEASE.
pub const RELEASE: u8 = 2;
/// \[EXTENSION\] OPENED.
pub const OPENED: u8 = 3;
/// \[EXTENSION\] DECLINED.
pub const DECLINED: u8 = 4;
/// \[EXTENSION\] STARTED.
pub const STARTED: u8 = 5;
/// \[EXTENSION\] ROWS.
pub const ROWS: u8 = 6;
/// \[EXTENSION\] DONE.
pub const DONE: u8 = 7;

/// What a message is called in an error about it.
const WHAT: &str = "message of a part";

/// \[EXTENSION\] What opens a part on a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    /// The snapshot its rows are read at, the asking statement's.
    pub snapshot: u64,
    /// The log position the member applies through before it reads.
    pub position: u64,
    /// The authorization identifier it runs as.
    pub auth: String,
    /// The current role it runs with, if any.
    pub role: Option<String>,
    /// The most threads the member gives it.
    pub workers: u32,
    /// The morsels asked of the member, in order.
    pub morsels: Vec<u32>,
    /// The fragment, as `spread/fragment.rs` writes it.
    pub fragment: Vec<u8>,
}

/// \[EXTENSION\] A message of a part.
#[derive(Debug, Clone)]
pub enum Message {
    /// Opens the part.
    Open(Open),
    /// The gathering node wants this morsel of the member no more, as it
    /// took its rows or reads it itself. The member does not begin it if it
    /// has not, and may run one more past the morsels it gave.
    Release(u32),
    /// The member runs the part, on so many threads.
    Opened(u32),
    /// The member does not run the part, and why.
    Declined(String),
    /// The member began this morsel.
    Started(u32),
    /// Rows of a morsel, in order.
    Rows(u32, Vec<Row>),
    /// A morsel ended, with its counts, its counted steps', then its
    /// part's rows read, then its CPU nanoseconds if known, its tally if it has one, and its error, if it
    /// failed.
    Done(u32, Vec<u64>, Option<Tally>, Option<SqlError>),
}

impl Message {
    /// Its bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Message::Open(open) => {
                out.put_u8(OPEN);
                out.put_u64(open.snapshot);
                out.put_u64(open.position);
                out.put_str(&open.auth);
                put_optional(&mut out, open.role.as_deref());
                out.put_u32(open.workers);
                out.put_u32(count_of(open.morsels.len()));
                for &m in &open.morsels {
                    out.put_u32(m);
                }
                out.put_bytes(&open.fragment);
            }
            Message::Release(m) => put_morsel(&mut out, RELEASE, *m),
            Message::Opened(workers) => put_morsel(&mut out, OPENED, *workers),
            Message::Declined(why) => {
                out.put_u8(DECLINED);
                out.put_str(why);
            }
            Message::Started(m) => put_morsel(&mut out, STARTED, *m),
            Message::Rows(m, rows) => {
                put_morsel(&mut out, ROWS, *m);
                out.put_u32(count_of(rows.len()));
                for r in rows {
                    put_row(&mut out, r);
                }
            }
            Message::Done(m, counts, tally, failed) => {
                put_morsel(&mut out, DONE, *m);
                out.put_u32(count_of(counts.len()));
                for &c in counts {
                    out.put_u64(c);
                }
                put_tally(&mut out, tally.as_ref());
                put_failure(&mut out, failed.as_ref());
            }
        }
        out
    }

    /// The message `bytes` hold.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if they are malformed.
    pub fn decode(bytes: &[u8]) -> Result<Message> {
        Message::read(Reader::received(bytes, WHAT))
    }

    /// The message `bytes` hold, the kind of each value of its rows beyond
    /// the standard, as a VECTOR, found among `types` (RULES.md D1608).
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if they are malformed.
    pub fn decode_with(bytes: &[u8], types: &TypeRegistry) -> Result<Message> {
        Message::read(Reader::received(bytes, WHAT).with_types(types))
    }

    /// The message `r` reads.
    fn read(mut r: Reader<'_>) -> Result<Message> {
        let message = match r.u8()? {
            OPEN => Message::Open(open(&mut r)?),
            RELEASE => Message::Release(r.u32()?),
            OPENED => Message::Opened(r.u32()?),
            DECLINED => Message::Declined(r.str()?),
            STARTED => Message::Started(r.u32()?),
            ROWS => {
                let m = r.u32()?;
                let count = r.u32()?;
                let rows = (0..count).map(|_| row(&mut r)).collect::<Result<Vec<Row>>>()?;
                Message::Rows(m, rows)
            }
            DONE => {
                let m = r.u32()?;
                let count = r.u32()?;
                let counts = (0..count).map(|_| r.u64()).collect::<Result<Vec<u64>>>()?;
                let tally = tally(&mut r)?;
                Message::Done(m, counts, tally, failure(&mut r)?)
            }
            other => return Err(r.corrupt(&format!("no message is of kind {other}"))),
        };
        r.finish()?;
        Ok(message)
    }
}

/// Writes `kind`, then `n`.
fn put_morsel(out: &mut Vec<u8>, kind: u8, n: u32) {
    out.put_u8(kind);
    out.put_u32(n);
}

/// Writes `text` as 0 for none, or 1 then it.
pub(crate) fn put_optional(out: &mut Vec<u8>, text: Option<&str>) {
    match text {
        Some(t) => {
            out.put_u8(1);
            out.put_str(t);
        }
        None => out.put_u8(0),
    }
}

/// The text `put_optional` wrote.
pub(crate) fn optional(r: &mut Reader<'_>) -> Result<Option<String>> {
    match r.u8()? {
        0 => Ok(None),
        1 => r.str().map(Some),
        other => Err(r.corrupt(&format!("{other} is no flag"))),
    }
}

/// An open message's body.
fn open(r: &mut Reader<'_>) -> Result<Open> {
    let (snapshot, position, auth) = (r.u64()?, r.u64()?, r.str()?);
    let role = optional(r)?;
    let workers = r.u32()?;
    let count = r.u32()?;
    let morsels = (0..count).map(|_| r.u32()).collect::<Result<Vec<u32>>>()?;
    let fragment = r.bytes()?.to_vec();
    Ok(Open { snapshot, position, auth, role, workers, morsels, fragment })
}

/// Writes `failed`: 0 for none, or 1 then its SQLCODE, SQLSTATE, rule and
/// message.
fn put_tally(out: &mut Vec<u8>, tally: Option<&Tally>) {
    let Some(t) = tally else { return out.put_u8(0) };
    out.put_u8(1);
    out.put_u64(t.held);
    out.put_u64(t.taken);
}

/// The tally `put_tally` wrote, if any.
fn tally(r: &mut Reader<'_>) -> Result<Option<Tally>> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(Tally { held: r.u64()?, taken: r.u64()? })),
        other => Err(r.corrupt(&format!("a tally's flag is {other}"))),
    }
}

/// Writes `failed`, 0 for none.
pub(crate) fn put_failure(out: &mut Vec<u8>, failed: Option<&SqlError>) {
    let Some(e) = failed else { return out.put_u8(0) };
    out.put_u8(1);
    out.put_u32(u32::from_le_bytes(e.sqlcode().to_le_bytes()));
    out.put_str(e.state.as_ref().map_or("", SqlState::as_str));
    out.put_str(e.rule().unwrap_or_default());
    out.put_str(&e.msg);
}

/// The error `put_failure` wrote, if any. Its SQLCODE is one of the
/// codes this build knows, as every member runs one build (RULES.md D57).
pub(crate) fn failure(r: &mut Reader<'_>) -> Result<Option<SqlError>> {
    if r.u8()? == 0 {
        return Ok(None);
    }
    let sqlcode = i32::from_le_bytes(r.u32()?.to_le_bytes());
    let code = code_of(sqlcode).ok_or_else(|| r.corrupt(&format!("no error is of SQLCODE {sqlcode}")))?;
    let (state, rule, msg) = (r.str()?, r.str()?, r.str()?);
    let state = if state.is_empty() { None } else { Some(SqlState::parse(&state).ok_or_else(|| r.corrupt("a malformed SQLSTATE"))?) };
    let rule = Some(rule).filter(|t| !t.is_empty());
    // A part only reads, and invokes no routine and no sequence, as its
    // fragment refuses them (`spread/fragment/expr.rs`), so no trigger
    // fires in it and its error names no triggered action.
    let mut e = SqlError { code, msg, pos: None, state, more: None };
    e.set_rule(rule);
    Ok(Some(e))
}

/// The code of SQLCODE `sqlcode`, if one is.
fn code_of(sqlcode: i32) -> Option<Code> {
    CODES.into_iter().find(|&c| SqlError::new(c, String::new()).sqlcode() == sqlcode)
}

/// Every code, in the order `listed` places them, so a code added does not
/// compile until it is listed here.
const CODES: [Code; 23] = [
    Code::Lexical,
    Code::Syntax,
    Code::SyntaxRule,
    Code::Privilege,
    Code::Constraint,
    Code::Data,
    Code::Cursor,
    Code::Signalled,
    Code::Cardinality,
    Code::Conflict,
    Code::Policy,
    Code::TransactionState,
    Code::Resources,
    Code::Connection,
    Code::Cancelled,
    Code::Dynamic,
    Code::InDoubt,
    Code::CommitFailed,
    Code::Damaged,
    Code::Io,
    Code::Corrupt,
    Code::Unsupported,
    Code::Api,
];

/// The place of `code` in `CODES`. It matches every code with no wildcard,
/// so a code added is a compile error until `CODES` lists it.
#[cfg(test)]
fn listed(code: Code) -> usize {
    match code {
        Code::Lexical => 0,
        Code::Syntax => 1,
        Code::SyntaxRule => 2,
        Code::Privilege => 3,
        Code::Constraint => 4,
        Code::Data => 5,
        Code::Cursor => 6,
        Code::Signalled => 7,
        Code::Cardinality => 8,
        Code::Conflict => 9,
        Code::Policy => 10,
        Code::TransactionState => 11,
        Code::Resources => 12,
        Code::Connection => 13,
        Code::Cancelled => 14,
        Code::Dynamic => 15,
        Code::InDoubt => 16,
        Code::CommitFailed => 17,
        Code::Damaged => 18,
        Code::Io => 19,
        Code::Corrupt => 20,
        Code::Unsupported => 21,
        Code::Api => 22,
    }
}

#[cfg(test)]
mod tests;
