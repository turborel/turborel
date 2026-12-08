//! \[DESIGN\] The records a following database holds of a transaction not
//! yet ended (RULES.md D38, D57, `db/standby.rs`). Each is held as its log
//! holds it, sealed or not, with its position. They are kept in a list that
//! spills (`spill/list.rs`). So a long transaction of the primary is held
//! in a work area's bytes (`settings::held_bytes`), as its undo entries are
//! on the primary. A record is kept sealed, so a row of an encrypted table
//! is held, and written to a spill area, no more plainly than its log
//! holds it.
//!
//! ```text
//! held record: position u64 | the record's bytes, as its log holds them
//! ```

use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::log::Lsn;
use crate::spill::{ListItem, ListSpace, SpillList};

mod covered;

pub(crate) use covered::{Covered, Ended};

/// A record a following database holds, with its position and its bytes as
/// its log holds them.
pub(crate) struct Followed {
    /// Its position in the log.
    pub(crate) at: Lsn,
    /// Its bytes, sealed or not.
    pub(crate) bytes: Vec<u8>,
}

impl ListItem for Followed {
    fn bytes(&self) -> usize {
        size_of::<Followed>().saturating_add(self.bytes.len())
    }
}

/// \[DESIGN\] The records held of one transaction, in position order.
pub(crate) struct FollowedRecords {
    list: SpillList<Followed>,
    /// The position of the first, once one is held.
    first: Option<Lsn>,
    /// \[EXTENSION\] Whether one is the prepare record of a branch over
    /// ranges, which a database promoted keeps prepared (RULES.md D3776).
    /// An anchor's is not kept, and ends as an open one does (RULES.md
    /// D4304).
    pub(crate) prepared: bool,
}

impl FollowedRecords {
    /// None yet, spilling in `space`.
    pub(crate) fn new(space: ListSpace) -> FollowedRecords {
        FollowedRecords { list: SpillList::new(space), first: None, prepared: false }
    }

    /// The position of the first record it holds, if it holds one. A
    /// checkpoint of the following database has recovery read from there.
    pub(crate) fn first(&self) -> Option<Lsn> {
        self.first
    }

    /// Holds `record`, after those held.
    ///
    /// # Errors
    ///
    /// The spill area's, SQLCODE -918 if it cannot be reserved. The record
    /// is held all the same, in memory.
    pub(crate) fn push(&mut self, record: Followed) -> Result<()> {
        self.first.get_or_insert(record.at);
        self.list.push(record, &mut encode)
    }

    /// Its records, in position order, read back a segment at a time.
    pub(crate) fn into_records(self) -> impl Iterator<Item = Result<Followed>> {
        self.list.into_segments(false, &decode).flat_map(|segment| match segment {
            Ok(records) => records.into_iter().map(Ok).collect::<Vec<_>>(),
            Err(e) => vec![Err(e)],
        })
    }
}

/// `record` as a record of a run.
fn encode(record: &Followed) -> Vec<u8> {
    let mut out = Vec::with_capacity(record.bytes.len().saturating_add(8));
    out.put_u64(record.at.0);
    out.extend_from_slice(&record.bytes);
    out
}

/// The held record `encode` wrote.
fn decode(bytes: &[u8]) -> Result<Followed> {
    let mut r = Reader::new(bytes, "held log record");
    let at = Lsn(r.u64()?);
    Ok(Followed { at, bytes: r.rest().to_vec() })
}

/// \[DESIGN\] Where a following database stands in the log it follows
/// (`db/standby.rs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Following {
    /// The position before which its files' checkpoint held every record,
    /// as it was opened. Records before it given again are applied already,
    /// except those of the transactions it then holds again.
    pub(crate) image: Lsn,
    /// The last position it took.
    pub(crate) replayed: Lsn,
    /// Whether a group keeps its log, as it does once it is opened to
    /// follow, replays or is promoted (RULES.md D57). It then makes no table that keeps
    /// state outside its directory and log (`db/standby/elsewhere.rs`).
    pub(crate) replicated: bool,
    /// The timestamps of the log it applied (`followed/covered.rs`).
    pub(crate) covered: Covered,
    /// \[EXTENSION\] The mark of a range restored in place its replay
    /// stopped before, if one did. It takes nothing past it from then on
    /// (`db/standby/marked.rs`, RULES.md D3751).
    pub(crate) marked: Option<Lsn>,
}
