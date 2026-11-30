//! \[DESIGN\] A transaction's changes to a table, and the garbage commits
//! make, as lists that spill (`spill/list.rs`, RULES.md D38). This file
//! gives what each holds in memory, and its record. Every number is
//! little-endian.
//!
//! ```text
//! change:  row id u64, or object id; flags u8, 1 if it has a position
//!          appended, 2 if it made an object, 4 if it made a group, 8 if
//!          it knows where it left the row's entry; with 8, its leaf u64
//!          and the tree's stamp u64; the position u64 if it has one; the
//!          columns kept u64; the objects it dropped, their count u32 and
//!          each id u64; then the entry it replaced, if its own
//! garbage: kind u8, then by kind: 0 own version, its row id u64, the
//!          columns kept u64 and its bytes; 1 older version, its row id
//!          u64, position u64 and the columns kept u64; 2 deletion, its row
//!          id u64; 3 undone, its position u64; 4 objects dropped, their
//!          count u32 and each id u64
//! ```

use super::{Change, Dead};
use crate::bytes::{Put, Reader};
use crate::engine::tree::Placed;
use crate::error::Result;
use crate::log::Lsn;
use crate::spill::ListItem;

/// The bytes a change, or garbage, is counted as holding beside the entry
/// it holds. It covers the largest fixed part of a change's record.
pub(super) const FIXED: usize = 48;

impl ListItem for Change {
    fn bytes(&self) -> usize {
        FIXED.saturating_add(self.before.as_ref().map_or(0, Vec::len)).saturating_add(self.dropped.len().saturating_mul(8))
    }
}

impl ListItem for Dead {
    fn bytes(&self) -> usize {
        FIXED.saturating_add(match self {
            Dead::Own(_, bytes, _) => bytes.len(),
            Dead::Objects(ids) => ids.len().saturating_mul(8),
            Dead::Older(..) | Dead::Deletion(_) | Dead::Undone(_) => 0,
        })
    }
}

/// The flag of a change that made an object.
const MADE: u8 = 2;
/// The flag of a change that made a group (`frozen/stamped.rs`).
const GROUP: u8 = 4;
/// The flag of a change that knows where it left the row's entry.
const PLACED: u8 = 8;

/// Writes `ids`, their count then each.
fn put_ids(ids: &[u64], out: &mut Vec<u8>) {
    out.put_u32(u32::try_from(ids.len()).unwrap_or(u32::MAX));
    for &id in ids {
        out.put_u64(id);
    }
}

/// The ids `put_ids` wrote.
fn read_ids(r: &mut Reader<'_>) -> Result<Vec<u64>> {
    let count = r.u32()?;
    (0..count).map(|_| r.u64()).collect()
}

/// `change` as a record.
pub(super) fn encode_change(change: &Change) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_u64(change.id);
    let placed = if change.placed.is_some() { PLACED } else { 0 };
    out.put_u8(u8::from(change.appended.is_some()) | if change.made { MADE } else { 0 } | if change.group { GROUP } else { 0 } | placed);
    if change.placed.is_some() {
        out.put_u64(change.placed.leaf);
        out.put_u64(change.placed.stamp);
    }
    if let Some(at) = change.appended {
        out.put_u64(at.0);
    }
    out.put_u64(change.unchanged);
    put_ids(&change.dropped, &mut out);
    out.extend_from_slice(change.before.as_deref().unwrap_or_default());
    out
}

/// The change of a record `encode_change` made.
pub(super) fn decode_change(record: &[u8]) -> Result<Change> {
    let mut r = Reader::new(record, "row change");
    let id = r.u64()?;
    let flags = r.u8()?;
    let placed = if flags & PLACED == PLACED { Placed { leaf: r.u64()?, stamp: r.u64()? } } else { Placed::default() };
    let appended = if flags & 1 == 1 { Some(Lsn(r.u64()?)) } else { None };
    let unchanged = r.u64()?;
    let dropped = read_ids(&mut r)?;
    let rest = r.rest();
    let (made, group) = (flags & MADE == MADE, flags & GROUP == GROUP);
    Ok(Change { id, before: (!rest.is_empty()).then(|| rest.to_vec()), appended, dropped, made, unchanged, group, placed })
}

/// `dead` as a record.
pub(super) fn encode_dead(dead: &Dead) -> Vec<u8> {
    let mut out = Vec::new();
    match dead {
        Dead::Own(id, bytes, unchanged) => {
            out.put_u8(0);
            out.put_u64(*id);
            out.put_u64(*unchanged);
            out.extend_from_slice(bytes);
        }
        Dead::Older(id, at, unchanged) => {
            out.put_u8(1);
            out.put_u64(*id);
            out.put_u64(at.0);
            out.put_u64(*unchanged);
        }
        Dead::Deletion(id) => {
            out.put_u8(2);
            out.put_u64(*id);
        }
        Dead::Undone(at) => {
            out.put_u8(3);
            out.put_u64(at.0);
        }
        Dead::Objects(ids) => {
            out.put_u8(4);
            put_ids(ids, &mut out);
        }
    }
    out
}

/// The garbage of a record `encode_dead` made.
pub(super) fn decode_dead(record: &[u8]) -> Result<Dead> {
    let mut r = Reader::new(record, "row garbage");
    let dead = match r.u8()? {
        0 => {
            let (id, unchanged) = (r.u64()?, r.u64()?);
            Dead::Own(id, r.rest().to_vec(), unchanged)
        }
        1 => Dead::Older(r.u64()?, Lsn(r.u64()?), r.u64()?),
        2 => Dead::Deletion(r.u64()?),
        3 => Dead::Undone(Lsn(r.u64()?)),
        4 => Dead::Objects(read_ids(&mut r)?),
        _ => return Err(r.corrupt("not a kind of garbage")),
    };
    r.finish()?;
    Ok(dead)
}

// Unit tests that each record is read back as written (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    /// Verifies: [DESIGN] RULES.md D38. Each kind of change and of garbage
    /// is read back from its record as it was written. A record of no kind
    /// of garbage is SQLCODE -916.
    #[test]
    fn records_are_read_back_as_written() {
        for change in [
            Change::of_row(1, None, None, Vec::new()),
            Change::of_row(2, Some(vec![1, 2, 3]), None, vec![7, 8]),
            Change::of_row(3, None, Some(Lsn(9)), vec![5]),
            Change { made: true, ..Change::of_row(4, None, None, Vec::new()) },
            Change { unchanged: 0b101, ..Change::of_row(5, Some(vec![6]), None, Vec::new()) },
            Change { group: true, ..Change::of_row(7, None, None, Vec::new()) },
            Change { placed: Placed { leaf: 11, stamp: 12 }, ..Change::of_row(8, None, Some(Lsn(3)), Vec::new()) },
        ] {
            let back = decode_change(&encode_change(&change)).unwrap();
            assert_eq!(
                (back.id, back.before.clone(), back.appended, back.dropped.clone(), back.made, back.unchanged, back.group, back.placed),
                (
                    change.id,
                    change.before.clone(),
                    change.appended,
                    change.dropped.clone(),
                    change.made,
                    change.unchanged,
                    change.group,
                    change.placed
                )
            );
            assert!(back.bytes() >= FIXED);
        }
        for dead in
            [Dead::Own(1, vec![4, 5], 3), Dead::Older(2, Lsn(7), 9), Dead::Deletion(3), Dead::Undone(Lsn(8)), Dead::Objects(vec![3, 4])]
        {
            let record = encode_dead(&dead);
            assert_eq!(encode_dead(&decode_dead(&record).unwrap()), record);
            assert!(dead.bytes() >= FIXED);
        }
        assert_eq!(decode_dead(&[9]).err().map(|e| e.code), Some(Code::Corrupt));
    }
}
