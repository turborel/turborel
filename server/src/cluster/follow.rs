//! \[EXTENSION\] A writer's catching up with its range's log before it
//! writes (RULES.md D3107, D3114). A compute node that claims a range
//! replays every record before its claim, the ones the writer before it
//! committed among them, and only then is promoted. A read may be answered
//! by a log node behind the group, which tells the log committed short of
//! the claim and gives no record past that. Such a read is no end of the
//! log: it is asked again until a log node tells the log committed through
//! the claim.

use std::time::Duration;

use turborel::error::{Code, Result, SqlError};
use turborel_replication::Lsn;

use super::client::Read;
use super::clock::{Clock, passed};

/// \[EXTENSION\] Replays through `replay` the records `read` gives from
/// `from`, read again a `tick` of `clock` later while it tells the log
/// committed short of `claim`, for `patience` at most. Gives the position
/// after the last record replayed.
///
/// # Errors
///
/// As `read` or `replay`; SQLCODE -915 if no read told the log committed
/// through `claim` within `patience`.
pub fn caught_up(
    (claim, from): (Lsn, Lsn),
    (clock, patience, tick): (&dyn Clock, Duration, Duration),
    mut read: impl FnMut(Lsn) -> Result<Read>,
    mut replay: impl FnMut(Vec<(Lsn, Vec<u8>)>) -> Result<()>,
) -> Result<Lsn> {
    let began = clock.now();
    let mut next = from;
    loop {
        let (committed, records) = read(next)?;
        let last = records.last().map(|&(at, _)| at);
        if let Some(last) = last {
            replay(records)?;
            next = Lsn(last.0.saturating_add(1));
            if next <= committed {
                continue;
            }
        }
        if committed >= claim {
            return Ok(next);
        }
        if passed(clock, began, patience) {
            return Err(behind(committed, claim));
        }
        clock.sleep(tick);
    }
}

/// The error of the log told committed short of a writer's claim for as
/// long as it waits.
fn behind(committed: Lsn, claim: Lsn) -> SqlError {
    SqlError::new(
        Code::Io,
        format!(
            "[EXTENSION] RULES.md D3114: the log nodes tell the range's log committed through {} only, short of the claim at {}, so the node does not write yet",
            committed.0, claim.0
        ),
    )
}
