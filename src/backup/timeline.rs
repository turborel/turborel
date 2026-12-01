//! \[EXTENSION\] The archive's layout, version 1, and its timelines
//! (RULES.md D163, D165). Each timeline's records are archived under a
//! prefix of its own, a segment an object named by its first and last
//! positions. So a timeline begun by a restore never writes over the
//! segments of the one it branched from, though positions after the branch
//! repeat. Each timeline but the first has a history object naming its
//! ancestors. Each ancestor comes with its last position that the
//! timeline's records follow, and the history says when the timeline
//! began. Writing the history is the claim on the timeline's number, as a
//! target never replaces an object, so restores at once through one
//! archive each take a number of its own (RULES.md D1592). A database
//! whose timeline was begun with no archive named claims it as it first
//! archives there, and refuses to archive under a history of another
//! lineage (D1597).
//!
//! ```text
//! archive/<timeline, 8 digits>/<first, 20 digits>-<last, 20 digits>
//! archive/<timeline, 8 digits>.history
//! history:  format u8 (ARCHIVE_FORMAT) | timeline u32 | began i128 |
//!           ancestors u32, each: timeline u32 | branch u64
//! ```

use std::sync::Arc;

use super::object::{ObjectIn, Reading, Writing, write_one};
use super::target::{BackupTarget, SEPARATOR};
use super::{ARCHIVE, HISTORY_SUFFIX};
use crate::bytes::{Put, Reader};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::Lsn;

/// \[EXTENSION\] The format of the archive's layout and history objects
/// this code writes and reads.
pub const ARCHIVE_FORMAT: u8 = 1;

/// \[EXTENSION\] The first timeline, of a database never restored.
pub const FIRST_TIMELINE: u32 = 1;

/// \[EXTENSION\] SQLSTATE TBB03, archiving refused as the archive holds
/// the database's timeline of another lineage (SQLCODE -910, RULES.md
/// D1597). It is of the implementation's class TB, beside TBB01 and TBB02.
pub const ARCHIVE_TIMELINE_TAKEN: SqlState = SqlState::of_bytes(*b"TBB03");

/// \[EXTENSION\] A segment of the archive. It holds its timeline, the
/// positions of its first and last records, and its object's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// Its timeline.
    pub timeline: u32,
    /// Its first record's position.
    pub first: Lsn,
    /// Its last record's position.
    pub last: Lsn,
    /// Its object.
    pub name: String,
}

/// The prefix of timeline `timeline`'s segments.
pub fn timeline_prefix(timeline: u32) -> String {
    format!("{ARCHIVE}{timeline:08}/")
}

/// The object of timeline `timeline`'s history.
pub fn history_name(timeline: u32) -> String {
    format!("{ARCHIVE}{timeline:08}{HISTORY_SUFFIX}")
}

/// The object of a segment of `timeline` from `first` to `last`.
pub fn segment_name(timeline: u32, first: Lsn, last: Lsn) -> String {
    format!("{}{:020}-{:020}", timeline_prefix(timeline), first.0, last.0)
}

/// The segment object `name` is, of timeline `timeline`, if it is one.
fn segment_of(timeline: u32, name: &str) -> Option<Segment> {
    let rest = name.strip_prefix(&timeline_prefix(timeline))?;
    let (first, last) = rest.split_once('-')?;
    let (first, last) = (Lsn(first.parse().ok()?), Lsn(last.parse().ok()?));
    Some(Segment { timeline, first, last, name: name.to_owned() })
}

/// \[EXTENSION\] The segments of timeline `timeline` in `target`, in
/// position order.
///
/// # Errors
///
/// The target's.
pub fn segments(target: &dyn BackupTarget, timeline: u32) -> Result<Vec<Segment>> {
    let mut found: Vec<Segment> = target.list(&timeline_prefix(timeline))?.iter().filter_map(|n| segment_of(timeline, n)).collect();
    found.sort_by_key(|s| s.first);
    Ok(found)
}

/// \[EXTENSION\] The highest timeline `target`'s archive has segments or a
/// history of, if any.
///
/// # Errors
///
/// The target's.
pub fn highest(target: &dyn BackupTarget) -> Result<Option<u32>> {
    let names = target.list(ARCHIVE)?;
    let timeline = |n: &String| n.strip_prefix(ARCHIVE)?.split([SEPARATOR, '.']).next()?.parse::<u32>().ok();
    Ok(names.iter().filter_map(timeline).max())
}

/// \[EXTENSION\] A timeline's ancestry. It lists each ancestor, oldest
/// first, with its last position that the next follows.
pub type Ancestry = Vec<(u32, Lsn)>;

/// \[EXTENSION\] What a timeline's history holds (RULES.md D1598). It is
/// the timeline's ancestry and when it began, in microseconds from 1970.
/// Two databases restored alike from one backup have one ancestry, but
/// were begun apart, so their lineages differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lineage {
    /// Its ancestors, oldest first.
    pub ancestors: Ancestry,
    /// When it began.
    pub began: i64,
}

impl Lineage {
    /// The lineage of a timeline begun at `began`, after the last record
    /// `branch` of timeline `parent`, whose ancestry is `ancestry`.
    pub fn after(mut ancestry: Ancestry, (parent, branch): (u32, Lsn), began: i64) -> Lineage {
        ancestry.push((parent, branch));
        Lineage { ancestors: ancestry, began }
    }
}

/// \[EXTENSION\] The ancestry of `timeline` in `target`. It is empty for
/// the first, or for a timeline without a history object.
///
/// # Errors
///
/// SQLCODE -916 (SQLSTATE TBB01) if its history is damaged, or the target's.
pub fn ancestry(target: &Arc<dyn BackupTarget>, timeline: u32, reading: &Reading) -> Result<Ancestry> {
    let name = history_name(timeline);
    if !super::decide::has_history((timeline == FIRST_TIMELINE, target.list(&name)?.contains(&name))) {
        return Ok(Vec::new());
    }
    Ok(read_history(target, timeline, reading)?.ancestors)
}

/// The lineage the history of `timeline` in `target` holds.
fn read_history(target: &Arc<dyn BackupTarget>, timeline: u32, reading: &Reading) -> Result<Lineage> {
    let name = history_name(timeline);
    let bytes = ObjectIn::only(target, &name, reading)?;
    decode(&bytes, timeline).map_err(|e| super::damaged(&name, &e.msg))
}

/// The lineage `bytes` encode, as the history of `timeline`. A history
/// that names another timeline is damage, as an object read under another's
/// name would be.
fn decode(bytes: &[u8], timeline: u32) -> Result<Lineage> {
    let mut r = Reader::new(bytes, "a timeline's history");
    if r.u8()? != ARCHIVE_FORMAT {
        return Err(SqlError::new(Code::Corrupt, "[EXTENSION] RULES.md D165: a history of an unknown format"));
    }
    let stored = r.u32()?;
    if stored != timeline {
        return Err(SqlError::new(
            Code::Corrupt,
            format!("[EXTENSION] RULES.md D165: the history of timeline {timeline} is that of timeline {stored}"),
        ));
    }
    let began = i64::try_from(r.i128()?).map_err(|_| r.corrupt("an instant is out of range"))?;
    let mut ancestors = Vec::new();
    for _ in 0..r.u32()? {
        ancestors.push((r.u32()?, Lsn(r.u64()?)));
    }
    r.finish()?;
    Ok(Lineage { ancestors, began })
}

/// \[EXTENSION\] Writes the history of timeline `timeline`, of lineage
/// `lineage`, to `target`.
///
/// # Errors
///
/// SQLCODE -910 if the target holds one already (objects are never
/// replaced). -900 if there are more ancestors than a u32 counts. Else
/// the target's.
pub fn write_history(target: &dyn BackupTarget, (timeline, lineage): (u32, &Lineage), writing: &Writing) -> Result<()> {
    let mut out = vec![ARCHIVE_FORMAT];
    out.put_u32(timeline);
    out.put_i128(i128::from(lineage.began));
    out.put_u32(super::manifest::count(lineage.ancestors.len(), "ancestors")?);
    for (ancestor, branch) in &lineage.ancestors {
        out.put_u32(*ancestor);
        out.put_u64(branch.0);
    }
    write_one(target, &history_name(timeline), writing, &out).map(|_| ())
}

/// \[EXTENSION\] Claims the timeline a restore begins, of lineage
/// `lineage`, by writing its history to `target` (RULES.md D1592). It is
/// the first past `past` and past every timeline the target has, so never
/// one whose segments are there without a history. A history another
/// restore wrote meanwhile is that one's claim, and the next number past
/// it is tried. Each try is of a number past the last, so the tries end,
/// at the highest number a timeline has.
///
/// # Errors
///
/// SQLCODE -910 if no number past `past` is free. Else as `write_history`
/// fails other than by another's claim, or as the target fails.
pub fn claim(target: &dyn BackupTarget, (past, lineage): (u32, &Lineage), writing: &Writing) -> Result<u32> {
    let mut tried = past;
    loop {
        let next = highest(target)?.unwrap_or(tried).max(tried).checked_add(1).ok_or_else(|| {
            SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D1592: no timeline past {past} is free, the last a timeline has taken"))
        })?;
        match write_history(target, (next, lineage), writing) {
            Ok(()) => return Ok(next),
            Err(e) => {
                let name = history_name(next);
                if !target.list(&name)?.contains(&name) {
                    return Err(e);
                }
            }
        }
        tried = next;
    }
}

/// \[EXTENSION\] Claims timeline `timeline`, of lineage `lineage`, in the
/// archive `target` a database is about to archive it into (RULES.md
/// D1597). With no history there, writing one is the claim, as a restore's
/// is. A history there of the same lineage is this database's own, written
/// by the restore or the copy that began the timeline or by an archiving
/// before, and the archiving goes on. One of another lineage is another
/// database's. The first timeline has no history, and is not claimed.
///
/// # Errors
///
/// SQLCODE -910 (SQLSTATE TBB03) if the history there is of another
/// lineage. SQLCODE -916 (SQLSTATE TBB01) if it is damaged. Else as the
/// target fails.
pub fn claim_archived(
    target: &Arc<dyn BackupTarget>,
    (timeline, lineage): (u32, &Lineage),
    (writing, reading): (&Writing, &Reading),
) -> Result<()> {
    if timeline == FIRST_TIMELINE {
        return Ok(());
    }
    let name = history_name(timeline);
    if !target.list(&name)?.contains(&name) {
        let Err(e) = write_history(&**target, (timeline, lineage), writing) else { return Ok(()) };
        // Another database's claim made meanwhile is read as any other.
        if !target.list(&name)?.contains(&name) {
            return Err(e);
        }
    }
    if read_history(target, timeline, reading)? == *lineage {
        return Ok(());
    }
    Err(SqlError::new(
        Code::Api,
        format!(
            "[EXTENSION] RULES.md D1597: the archive at {} holds timeline {timeline} of another database, begun apart from this one, so this one archives nothing there. Restore it again through that archive, which takes a timeline free there",
            target.location()
        ),
    )
    .with_state(ARCHIVE_TIMELINE_TAKEN))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D163, the archive's names. A segment's
    /// object sorts by timeline and position, and is read back.
    #[test]
    fn segment_names_round_trip() {
        let name = segment_name(2, Lsn(10), Lsn(19));
        assert_eq!(name, "archive/00000002/00000000000000000010-00000000000000000019");
        assert_eq!(segment_of(2, &name).map(|s| (s.first, s.last)), Some((Lsn(10), Lsn(19))));
        assert_eq!(segment_of(3, &name), None);
        assert_eq!(history_name(3), "archive/00000003.history");
        let mut bytes = vec![ARCHIVE_FORMAT];
        bytes.put_u32(3);
        bytes.put_i128(5);
        bytes.put_u32(1);
        bytes.put_u32(1);
        bytes.put_u64(7);
        assert_eq!(decode(&bytes, 3).unwrap(), Lineage { ancestors: vec![(1, Lsn(7))], began: 5 });
    }

    /// Verifies: [EXTENSION] RULES.md D165, a history names its timeline.
    /// One read as another timeline's history is refused as damage
    /// (SQLCODE -916). It was once taken, the timeline it stores never
    /// read.
    #[test]
    fn a_history_of_another_timeline_is_refused() {
        let mut bytes = vec![ARCHIVE_FORMAT];
        bytes.put_u32(3);
        bytes.put_i128(0);
        bytes.put_u32(0);
        assert_eq!(decode(&bytes, 3).unwrap().ancestors, Vec::new());
        assert_eq!(decode(&bytes, 4).unwrap_err().code, Code::Corrupt);
    }

    /// Verifies: [EXTENSION] RULES.md D165, the archive's timelines. The
    /// highest is read whole from a segment's or a history's name, though
    /// it has more than the 8 digits its name pads it to.
    #[test]
    fn the_highest_timeline_is_read_whole() {
        let target = super::super::MemoryTarget::new("memory:t");
        assert_eq!(highest(&target).unwrap(), None);
        for name in [segment_name(2, Lsn(1), Lsn(2)), history_name(123_456_789)] {
            let upload = target.begin(&name).unwrap();
            target.finish(upload).unwrap();
        }
        assert_eq!(highest(&target).unwrap(), Some(123_456_789));
        let upload = target.begin(&segment_name(u32::MAX, Lsn(1), Lsn(2))).unwrap();
        target.finish(upload).unwrap();
        assert_eq!(highest(&target).unwrap(), Some(u32::MAX));
    }
}
