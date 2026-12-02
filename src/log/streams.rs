//! \[DESIGN\] Where a checkpoint holds each log stream (RULES.md D1643). A
//! database's catalog image, and the checkpoint object a store keeps of it,
//! name for each log stream the position the checkpoint holds every change
//! of it before, and the position recovery reads it from. A database has
//! one stream today, its log, stream 0 (`disk/block/owner.rs`), named
//! first. A later release that gives each range or each node's thread a
//! stream of its own names those after it, and this release keeps what it
//! finds of them as it found it.
//!
//! ```text
//! streams: count u32, each stream u64 | through u64 | start u64
//! ```

use super::Lsn;
use crate::bytes::{Put, Reader, count_of};
use crate::disk::block::DATABASE_STREAM;
use crate::error::Result;

/// \[DESIGN\] Where a checkpoint holds one log stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamPositions {
    /// The stream.
    pub stream: u64,
    /// The position the checkpoint holds every change of it before.
    pub through: Lsn,
    /// Where recovery reads it from.
    pub start: Lsn,
}

/// Puts the streams of a checkpoint, the database's own log first, at
/// `through` and `start`, then `others`, to `out`.
pub fn put_streams(out: &mut Vec<u8>, (through, start): (Lsn, Lsn), others: &[StreamPositions]) {
    out.put_u32(count_of(others.len().saturating_add(1)));
    let own = StreamPositions { stream: DATABASE_STREAM, through, start };
    for s in std::iter::once(&own).chain(others) {
        out.put_u64(s.stream);
        out.put_u64(s.through.0);
        out.put_u64(s.start.0);
    }
}

/// The streams `r` holds next: the database's own log's `through` and
/// `start`, then the others.
///
/// # Errors
///
/// SQLCODE -916 if they are cut short, none is listed, or the first is not
/// the database's own log.
pub fn get_streams(r: &mut Reader<'_>) -> Result<((Lsn, Lsn), Vec<StreamPositions>)> {
    let count = r.u32()?;
    let all = (0..count)
        .map(|_| Ok(StreamPositions { stream: r.u64()?, through: Lsn(r.u64()?), start: Lsn(r.u64()?) }))
        .collect::<Result<Vec<_>>>()?;
    let mut all = all.into_iter();
    let Some(own) = all.next() else { return Err(r.corrupt("it names no log stream")) };
    if own.stream != DATABASE_STREAM {
        return Err(r.corrupt("its first log stream is not the database's own"));
    }
    Ok(((own.through, own.start), all.collect()))
}
