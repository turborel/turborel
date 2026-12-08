//! \[EXTENSION\] The records that mark where a transaction stands. Three
//! are those recovery to a point stops at (RULES.md D164). One is a
//! commit, with the time it committed by the database's clock. Another is
//! a restore point, with its name. A third marks where a cluster's range
//! was restored in place, naming the last record the restore holds
//! (RULES.md D3751). None is ever sealed (`log/sealed.rs`), because none
//! holds a row. So a restore, and a node following a range's log, reads
//! them from a record's bytes without the database's types or keys
//! (`commit_wall`, `point_name`, `restored_branch`). The fourth is a
//! branch's prepare record, and the fifth the end of a decision kept for
//! branches, its name alone. No recovery stops at either (RULES.md D3776,
//! D3777).

use super::fields::{put_table, table};
use super::kinds::{COMMIT, FORGOTTEN, RANGE_RESTORED, RESTORE_POINT};
use super::{Change, RECORD_VERSION};
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::txn::Timestamp;

/// Where a record's body begins, after its version, kind and transaction.
const BODY: usize = 10;

/// Writes a commit's body, its timestamp, wall time, floor and global
/// timestamp. The floor and global timestamp go last, so its wall time is
/// read without them (`commit_wall`).
pub(super) fn put_commit(out: &mut Vec<u8>, (at, wall): (Timestamp, i64), floor: Timestamp, global: Timestamp) {
    out.put_u64(at);
    out.put_i128(i128::from(wall));
    out.put_u64(floor);
    out.put_u64(global);
}

/// A commit, as `put_commit` wrote it.
fn commit(r: &mut Reader<'_>) -> Result<Change> {
    let at = r.u64()?;
    let wall = wall(r)?;
    let floor = r.u64()?;
    Ok(Change::Commit { at, wall, floor, global: r.u64()? })
}

/// \[EXTENSION\] Writes a prepare record's body, its branch's name, its
/// hybrid time, the tables it joined, of an anchor's branch the other
/// ranges of its transaction, and of another its fellows (RULES.md D3776,
/// D3777, D4250).
pub(super) fn put_prepared(out: &mut Vec<u8>, (name, time): (&[u8], u64), joined: &[QualifiedName], (ranges, fellows): (&[u64], &[u64])) {
    out.put_bytes(name);
    out.put_u64(time);
    out.put_u32(u32::try_from(joined.len()).unwrap_or(u32::MAX));
    for table in joined {
        put_table(out, table);
    }
    for listed in [ranges, fellows] {
        out.put_u32(u32::try_from(listed.len()).unwrap_or(u32::MAX));
        for range in listed {
            out.put_u64(*range);
        }
    }
}

/// A record of kind `tag` that marks where a transaction stands, as this
/// module writes it.
pub(super) fn marked(r: &mut Reader<'_>, tag: u8) -> Result<Change> {
    match tag {
        COMMIT => commit(r),
        RESTORE_POINT => point(r),
        RANGE_RESTORED => restored(r),
        _ => branched(r, tag),
    }
}

/// A record of a branch of kind `tag`: a prepare, as `put_prepared` wrote
/// it, or a decision forgotten, of its name alone.
fn branched(r: &mut Reader<'_>, tag: u8) -> Result<Change> {
    let name = r.bytes()?.to_vec();
    if tag == FORGOTTEN {
        return Ok(Change::Forgotten { name });
    }
    let time = r.u64()?;
    let count = r.u32()?;
    let mut joined = Vec::new();
    for _ in 0..count {
        joined.push(table(r)?);
    }
    let ranges = (0..r.u32()?).map(|_| r.u64()).collect::<Result<Vec<u64>>>()?;
    let fellows = (0..r.u32()?).map(|_| r.u64()).collect::<Result<Vec<u64>>>()?;
    Ok(Change::Prepared { name, time, joined, ranges, fellows })
}

/// Writes a restore point's body, its name and wall time.
pub(super) fn put_point(out: &mut Vec<u8>, name: &str, wall: i64) {
    out.put_str(name);
    out.put_i128(i128::from(wall));
}

/// A restore point, as `put_point` wrote it.
fn point(r: &mut Reader<'_>) -> Result<Change> {
    let name = r.str()?;
    Ok(Change::RestorePoint { name, wall: wall(r)? })
}

/// Writes a range restored's body, its branch and wall time.
pub(super) fn put_restored(out: &mut Vec<u8>, branch: u64, wall: i64) {
    out.put_u64(branch);
    out.put_i128(i128::from(wall));
}

/// A range restored, as `put_restored` wrote it.
fn restored(r: &mut Reader<'_>) -> Result<Change> {
    let branch = r.u64()?;
    Ok(Change::RangeRestored { branch, wall: wall(r)? })
}

/// A wall time, microseconds from 1970-01-01 00:00 UTC.
fn wall(r: &mut Reader<'_>) -> Result<i64> {
    i64::try_from(r.i128()?).map_err(|_| r.corrupt("a wall time is out of range"))
}

/// The body of `bytes` if they are a record of kind `kind`.
fn body(bytes: &[u8], kind: u8) -> Option<Reader<'_>> {
    let is = bytes.first() == Some(&RECORD_VERSION) && bytes.get(1) == Some(&kind);
    is.then(|| Reader::new(bytes.get(BODY..).unwrap_or_default(), "log record"))
}

/// \[EXTENSION\] When the commit `bytes` record committed, if they are a
/// commit's record.
pub fn commit_wall(bytes: &[u8]) -> Option<i64> {
    let mut r = body(bytes, COMMIT)?;
    r.u64().ok()?;
    wall(&mut r).ok()
}

/// \[EXTENSION\] The name of the restore point `bytes` record, if they are
/// a restore point's record.
pub fn point_name(bytes: &[u8]) -> Option<String> {
    body(bytes, RESTORE_POINT)?.str().ok()
}

/// \[EXTENSION\] The last record a range's restore in place holds, if
/// `bytes` are the record marking it (RULES.md D3751).
pub fn restored_branch(bytes: &[u8]) -> Option<u64> {
    body(bytes, RANGE_RESTORED)?.u64().ok()
}

/// \[EXTENSION\] The record marking a range restored in place as of
/// `branch`, the restore decided at `wall`, as its page node's opening
/// that finishes the restore appends it (RULES.md D3751).
pub fn restored_mark(branch: u64, wall: i64) -> Vec<u8> {
    super::Record { tx: crate::txn::NO_TRANSACTION, change: Change::RangeRestored { branch, wall } }.encode()
}

// Unit tests of the marks read from a record's bytes (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::super::Record;
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D164. Recovery to a point reads a
    /// commit's wall time and a restore point's name without decoding a
    /// record whole. It reads none from a record of another kind.
    #[test]
    fn commits_and_points_are_read_from_bytes() {
        let commit = Record { tx: 3, change: Change::Commit { at: 9, wall: -5, floor: 8, global: 0 } }.encode();
        let point = Record { tx: 0, change: Change::RestorePoint { name: "P".into(), wall: 4 } }.encode();
        assert_eq!(commit_wall(&commit), Some(-5));
        assert_eq!(point_name(&point), Some("P".to_owned()));
        assert_eq!(commit_wall(&point), None);
        assert_eq!(point_name(&commit), None);
        assert_eq!(commit_wall(&[]), None);
    }

    /// Verifies: [EXTENSION] RULES.md D3751. The mark of a range restored
    /// in place gives its branch from its bytes alone, and no other record
    /// gives one.
    #[test]
    fn a_restore_mark_gives_its_branch() {
        let mark = restored_mark(41, 7);
        assert_eq!(restored_branch(&mark), Some(41));
        let point = Record { tx: 0, change: Change::RestorePoint { name: "P".into(), wall: 4 } }.encode();
        assert_eq!(restored_branch(&point), None);
        assert_eq!(point_name(&mark), None);
        assert!(matches!(
            Record::decode(&mark, &crate::db::Database::new().types().unwrap()).unwrap().change,
            Change::RangeRestored { branch: 41, wall: 7 }
        ));
    }
}
