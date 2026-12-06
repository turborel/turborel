//! \[EXTENSION\] A status and a refusal of a service link, as an answer
//! carries them (RULES.md D3102, `wire.rs`).

use turborel::bytes::{Put, Reader};
use turborel::error::Result;

use super::Refusal;
use crate::Lsn;

/// \[EXTENSION\] What a node of the log service holds of a group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Whether it holds the group at all.
    pub known: bool,
    /// Whether it serves as the group's primary.
    pub serving: bool,
    /// Through where it knows the log committed.
    pub committed: Lsn,
    /// The claim in force, its epoch, and where its writer takes clients.
    pub epoch: u64,
    /// Where the writer of the claim takes clients.
    pub leader: String,
    /// \[EXTENSION\] Where the writer of the claim takes range links,
    /// empty if it takes none (RULES.md D3788).
    pub link: String,
    /// The nonce of the claim's writer, so a writer knows a claim of its
    /// own whose answer it never had.
    pub nonce: u64,
    /// The floor told it, below which records may go.
    pub floor: Lsn,
}

/// Writes `status`.
pub(super) fn put_status(out: &mut Vec<u8>, status: &Status) {
    out.put_u8(u8::from(status.known));
    out.put_u8(u8::from(status.serving));
    out.put_u64(status.committed.0);
    out.put_u64(status.epoch);
    out.put_str(&status.leader);
    out.put_str(&status.link);
    out.put_u64(status.nonce);
    out.put_u64(status.floor.0);
}

/// The status `r` holds next.
pub(super) fn status(r: &mut Reader<'_>) -> Result<Status> {
    let (known, serving) = (r.u8()? != 0, r.u8()? != 0);
    let (committed, epoch, leader, link) = (Lsn(r.u64()?), r.u64()?, r.str()?, r.str()?);
    Ok(Status { known, serving, committed, epoch, leader, link, nonce: r.u64()?, floor: Lsn(r.u64()?) })
}

/// The refusals' own kinds.
const NOT_PRIMARY: u8 = 1;
/// A writer fenced.
const FENCED: u8 = 2;
/// No such group.
const NO_GROUP: u8 = 3;
/// A failure.
const FAILED: u8 = 4;
/// A claim not committed yet.
const UNSETTLED: u8 = 5;
/// No room under the node's limit.
const FULL: u8 = 6;
/// A group a certificate does not bind (RULES.md D3590).
const UNBOUND: u8 = 7;

/// Writes `refusal`.
pub(super) fn put_refusal(out: &mut Vec<u8>, refusal: &Refusal) {
    match refusal {
        Refusal::NotPrimary(primary) => {
            out.put_u8(NOT_PRIMARY);
            out.put_u32(primary.unwrap_or(0));
        }
        Refusal::Fenced(epoch) => {
            out.put_u8(FENCED);
            out.put_u64(*epoch);
        }
        Refusal::Unsettled(epoch) => {
            out.put_u8(UNSETTLED);
            out.put_u64(*epoch);
        }
        Refusal::NoGroup => out.put_u8(NO_GROUP),
        Refusal::Failed(why) => {
            out.put_u8(FAILED);
            out.put_str(why);
        }
        Refusal::Full(why) => {
            out.put_u8(FULL);
            out.put_str(why);
        }
        Refusal::Unbound(why) => {
            out.put_u8(UNBOUND);
            out.put_str(why);
        }
    }
}

/// The refusal `r` holds next. A primary of number 0 is none known.
pub(super) fn refusal(r: &mut Reader<'_>) -> Result<Refusal> {
    Ok(match r.u8()? {
        NOT_PRIMARY => Refusal::NotPrimary(Some(r.u32()?).filter(|&p| p > 0)),
        FENCED => Refusal::Fenced(r.u64()?),
        UNSETTLED => Refusal::Unsettled(r.u64()?),
        NO_GROUP => Refusal::NoGroup,
        FAILED => Refusal::Failed(r.str()?),
        FULL => Refusal::Full(r.str()?),
        UNBOUND => Refusal::Unbound(r.str()?),
        other => return Err(r.corrupt(&format!("no refusal is of kind {other}"))),
    })
}
