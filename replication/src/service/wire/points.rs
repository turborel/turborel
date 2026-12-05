//! \[EXTENSION\] The point of a copy of a range and the copy made, as the
//! service link carries them (RULES.md D3730). A point is its kind and
//! then its value, as `wire.rs` says.

use turborel::bytes::{Put, Reader};
use turborel::error::Result;

use crate::Lsn;

/// \[EXTENSION\] The point a copy of a range is made as of (RULES.md
/// D3730), as AS OF names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyPoint {
    /// The log's end.
    End,
    /// After the record at this position, or the last before it.
    Position(Lsn),
    /// Before the first commit after this instant, microseconds from 1970.
    Time(i64),
    /// After the restore point of this name.
    Point(String),
}

/// \[EXTENSION\] A copy of a range made (RULES.md D3730).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Copied {
    /// The parent's checkpoint its files are as of.
    pub checkpoint: Lsn,
    /// The last record of the parent's it holds.
    pub branch: Lsn,
    /// The parent's records it holds past the checkpoint.
    pub records: u64,
    /// The timeline it begins.
    pub timeline: u32,
}

/// The kinds of a copy's point.
const AT_END: u8 = 0;
/// A position.
const AT_POSITION: u8 = 1;
/// A time.
const AT_TIME: u8 = 2;
/// A restore point.
const AT_POINT: u8 = 3;

/// Writes `point`, its kind and then its value.
pub(super) fn put_point(out: &mut Vec<u8>, point: &CopyPoint) {
    match point {
        CopyPoint::End => out.put_u8(AT_END),
        CopyPoint::Position(at) => {
            out.put_u8(AT_POSITION);
            out.put_u64(at.0);
        }
        CopyPoint::Time(micros) => {
            out.put_u8(AT_TIME);
            out.put_u64(u64::from_le_bytes(micros.to_le_bytes()));
        }
        CopyPoint::Point(name) => {
            out.put_u8(AT_POINT);
            out.put_str(name);
        }
    }
}

/// The point `r` holds next.
pub(super) fn point(r: &mut Reader<'_>) -> Result<CopyPoint> {
    Ok(match r.u8()? {
        AT_END => CopyPoint::End,
        AT_POSITION => CopyPoint::Position(Lsn(r.u64()?)),
        AT_TIME => CopyPoint::Time(i64::from_le_bytes(r.u64()?.to_le_bytes())),
        AT_POINT => CopyPoint::Point(r.str()?),
        other => return Err(r.corrupt(&format!("no point of a copy is of kind {other}"))),
    })
}
