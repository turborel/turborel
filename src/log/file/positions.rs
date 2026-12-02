//! \[DESIGN\] A file log's positions, each a segment's number above a
//! block id within it, and its segments' names (RULES.md D25, D1628), as
//! the parent module tells.

use std::path::Path;

use crate::disk::block::BlockId;
use crate::error::{Code, SqlError};
use crate::log::Lsn;

/// \[DESIGN\] Bits of a position that hold the block id within its
/// segment, half its 64 (RULES.md D1628). A segment's blocks start below
/// 2^32 bytes, and its number is below 2^32 too, so a log of segments of the
/// default size gives positions to 256 PiB of records over its life.
pub const OFFSET_BITS: u32 = 32;
/// The block id bits of a position.
pub(super) const OFFSET_MASK: u64 = (1 << OFFSET_BITS) - 1;
/// \[DESIGN\] The number of the last segment a position holds, 2^32 - 1
/// (RULES.md D1628). No segment is begun past it, and once it is full the
/// log takes no record more.
pub const LAST_SEGMENT: u64 = u64::MAX >> OFFSET_BITS;
/// The prefix and suffix of a segment file's name, around ten digits of the
/// segment's number, so a sorted listing is in log order.
const SEGMENT_PREFIX: &str = "segment-";
const SEGMENT_SUFFIX: &str = ".log";

/// The position of block `id` of segment `number`.
pub(super) fn lsn(number: u64, id: BlockId) -> Lsn {
    Lsn((number << OFFSET_BITS) | (id.0 & OFFSET_MASK))
}

/// The segment number and block id of position `lsn`.
pub(super) fn split(lsn: Lsn) -> (u64, BlockId) {
    (lsn.0 >> OFFSET_BITS, BlockId(lsn.0 & OFFSET_MASK))
}

/// The file name of segment `number`.
pub(super) fn segment_name(number: u64) -> String {
    format!("{SEGMENT_PREFIX}{number:010}{SEGMENT_SUFFIX}")
}

/// \[DESIGN\] The refusal of a segment past `LAST_SEGMENT`, or of a record
/// once that segment is full, by the log in `dir` (RULES.md D1628). A
/// position past it would hold no segment number, so positions would stop
/// rising, and they order commits and versions.
pub(super) fn spent(dir: &Path) -> SqlError {
    SqlError::new(
        Code::Io,
        format!(
            "[DESIGN] RULES.md D1628: the log in {} has filled segment {LAST_SEGMENT}, the last a position holds, so it takes no record more",
            dir.display()
        ),
    )
}

/// The segment number a file name gives, if it is a segment's.
pub(super) fn segment_number(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    name.strip_prefix(SEGMENT_PREFIX)?.strip_suffix(SEGMENT_SUFFIX)?.parse().ok()
}

// Unit tests of positions and names (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1628. A position splits into the
    /// segment and block id it was made of, to the last segment and the
    /// last id, and positions sort by segment, then id, across the 2^24th
    /// segment too. The last segment's name holds its number in ten digits.
    #[test]
    fn positions_split_as_made_and_sort_by_segment() {
        for (number, id) in [(0, 256), (1 << 24_u32, 9), (LAST_SEGMENT, OFFSET_MASK)] {
            assert_eq!(split(lsn(number, BlockId(id))), (number, BlockId(id)));
        }
        assert!(lsn((1 << 24) - 1, BlockId(OFFSET_MASK)) < lsn(1 << 24, BlockId(256)));
        assert_eq!(segment_name(LAST_SEGMENT), "segment-4294967295.log");
        assert_eq!(segment_number(Path::new(&segment_name(LAST_SEGMENT))), Some(LAST_SEGMENT));
    }
}
