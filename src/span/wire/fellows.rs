//! \[EXTENSION\] What a branch learns of its fellow branches (RULES.md
//! D4250, D4251). PREPARE names the transaction's ranges but its anchor,
//! so each branch prepared knows the others. PREPARED? asks a fellow's
//! range, while the anchor cannot be reached, whether its branch of the
//! transaction is prepared. Its range answers PREPARED with the branch's
//! prepare time, DECIDED with a decision it learned, or REFUSED once it
//! marked its branch, open and not prepared, never to prepare. This is
//! the cooperative termination protocol of Bernstein, Hadzilacos and
//! Goodman, "Concurrency Control and Recovery in Database Systems"
//! (Addison-Wesley, 1987), chapter 7. LEARNED? asks a range, from the
//! anchor keeping a decision, whether its branch learned it (RULES.md
//! D4299).

use super::{ASK_LEARNED, ASK_PREPARED, Message, PREPARE, REFUSED, put_ids};
use crate::bytes::{Put, Reader};
use crate::error::Result;

/// Writes `message`, a PREPARE, a PREPARED?, a LEARNED? or a REFUSED.
pub(super) fn put(out: &mut Vec<u8>, message: &Message) {
    if let Message::Prepare(seen, ranges) = message {
        out.put_u8(PREPARE);
        out.put_u64(*seen);
        put_ids(out, ranges);
    } else if let Message::AskPrepared(name, range) = message {
        out.put_u8(ASK_PREPARED);
        out.put_bytes(name);
        out.put_u64(*range);
    } else if let Message::AskLearned(name) = message {
        out.put_u8(ASK_LEARNED);
        out.put_bytes(name);
    } else {
        out.put_u8(REFUSED);
    }
}

/// The message of `kind`, PREPARE, PREPARED?, LEARNED? or REFUSED, whose
/// body `r` reads.
pub(super) fn message(kind: u8, r: &mut Reader<'_>) -> Result<Message> {
    Ok(match kind {
        PREPARE => {
            let seen = r.u64()?;
            let count = r.u32()?;
            Message::Prepare(seen, (0..count).map(|_| r.u64()).collect::<Result<_>>()?)
        }
        ASK_PREPARED => Message::AskPrepared(r.bytes()?.to_vec(), r.u64()?),
        ASK_LEARNED => Message::AskLearned(r.bytes()?.to_vec()),
        _ => Message::Refused,
    })
}
