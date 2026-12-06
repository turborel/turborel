//! \[DESIGN\] A space's manifest, checkpoints and copy descriptor
//! (RULES.md D1532, D1537, D1539). A manifest is the whole state of a
//! space at one commit. It names its directories and files, each file's
//! number, size and leaves, the copies that branched from it, and the
//! checkpoints it keeps. Manifests are numbered in a row, and the newest
//! is the space's state. Each is put only if no manifest of its number is
//! there, so two writers of one space cannot both commit (RULES.md D1534).
//!
//! ```text
//! manifest:   seq u64, epoch u32, next file u64,
//!             dirs u32, each path (str),
//!             table (`tree.rs`),
//!             files u32, each path (str), number u64, size u64,
//!               leaves inline (0) then a list, or rooted (1) then
//!               origin u32 and version u64,
//!             pins u32, each copy's directory (str), checkpoint u64,
//!             kept u32, each checkpoint through u64, start u64, its
//!               manifest u64, wall i64, taken i64,
//!             if it requires STORE_JOURNALED: journal id (str), covered u64
//! checkpoint: manifest u64, start u64, wall i64, highest u64, image (bytes)
//! descriptor: parent's directory (str), checkpoint u64, branch u64,
//!             timeline u32, wall i64, log object (str)
//! ```
//!
//! Each is framed (`frame.rs`). Paths are relative to the space's
//! directory. A manifest put while a local journal acknowledges the
//! space's commits requires the feature `STORE_JOURNALED` and names the
//! journal and the position of it the manifest covers, every record
//! before it (RULES.md D3592).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::frame::{Framed, frame, frame_declaring, unframe, unframe_declared};
use super::tree::{Ref, Refs, Table, get_refs, get_table};
use crate::bytes::{Put, Reader, count_of};
use crate::disk::features::{Features, STORE_JOURNALED};
use crate::error::Result;
use crate::log::{Lsn, StreamPositions, get_streams, put_streams};

/// The code of leaves named inline.
const INLINE: u8 = 0;
/// The code of leaves named through a root.
const ROOTED: u8 = 1;

/// \[DESIGN\] Where a file's leaves are named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Leaves {
    /// In the manifest.
    Inline(Refs),
    /// In a root object.
    Rooted(Ref),
}

/// \[DESIGN\] A file as a manifest names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileEntry {
    /// Its number in its space, which its objects are named by.
    pub(crate) id: u64,
    /// Its size in bytes.
    pub(crate) size: u64,
    /// Its leaves.
    pub(crate) leaves: Leaves,
}

/// \[DESIGN\] A copy branched from a space, which keeps the checkpoint it
/// reads (RULES.md D1539, D1541).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pin {
    /// The copy's directory.
    pub(crate) copy: PathBuf,
    /// The checkpoint it branched from.
    pub(crate) through: u64,
}

/// \[DESIGN\] A checkpoint a space keeps, and the manifest of its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Kept {
    /// The log position it holds every change before.
    pub(crate) through: u64,
    /// Where recovery from it reads the log from.
    pub(crate) start: u64,
    /// Its manifest.
    pub(crate) seq: u64,
    /// The wall time of its last commit.
    pub(crate) wall: i64,
    /// The wall time it was taken, which its retention is counted from.
    pub(crate) taken: i64,
}

/// \[DESIGN\] A space's state at one commit, as the module says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Manifest {
    /// Its number.
    pub(crate) seq: u64,
    /// The epoch of the claim that wrote it (RULES.md D1534).
    pub(crate) epoch: u32,
    /// The number the next file made takes.
    pub(crate) next_file: u64,
    /// Its directories.
    pub(crate) dirs: BTreeSet<PathBuf>,
    /// Its files.
    pub(crate) files: BTreeMap<PathBuf, FileEntry>,
    /// The copies branched from it.
    pub(crate) pins: Vec<Pin>,
    /// The checkpoints it keeps, oldest first.
    pub(crate) kept: Vec<Kept>,
    /// The journal acknowledging the space's commits, if one does.
    pub(crate) journal: Option<Mark>,
}

/// \[DESIGN\] The journal a manifest names, and how much of it the
/// manifest holds (RULES.md D3592).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mark {
    /// The journal's id, given as it was made.
    pub(crate) id: String,
    /// The position of the journal before which the manifest holds every
    /// record.
    pub(crate) covered: u64,
}

/// A path as a manifest writes it.
fn path_str(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Manifest {
    /// It, framed.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut table = Table::default();
        for entry in self.files.values() {
            match &entry.leaves {
                Leaves::Inline(refs) => table.add_all(refs),
                Leaves::Rooted(root) => {
                    table.add(&root.origin);
                }
            }
        }
        let mut out = Vec::new();
        out.put_u64(self.seq);
        out.put_u32(self.epoch);
        out.put_u64(self.next_file);
        out.put_u32(count_of(self.dirs.len()));
        self.dirs.iter().for_each(|d| out.put_str(&path_str(d)));
        table.put(&mut out);
        out.put_u32(count_of(self.files.len()));
        for (path, entry) in &self.files {
            out.put_str(&path_str(path));
            out.put_u64(entry.id);
            out.put_u64(entry.size);
            put_leaves(&mut out, &mut table, &entry.leaves);
        }
        out.put_u32(count_of(self.pins.len()));
        for pin in &self.pins {
            out.put_str(&path_str(&pin.copy));
            out.put_u64(pin.through);
        }
        out.put_u32(count_of(self.kept.len()));
        for kept in &self.kept {
            out.put_u64(kept.through);
            out.put_u64(kept.start);
            out.put_u64(kept.seq);
            out.put_u64(kept.wall.cast_unsigned());
            out.put_u64(kept.taken.cast_unsigned());
        }
        let Some(mark) = &self.journal else { return frame(Framed::Manifest, &out) };
        out.put_str(&mark.id);
        out.put_u64(mark.covered);
        frame_declaring(Framed::Manifest, Features { requires: STORE_JOURNALED, optional: 0 }, &out)
    }

    /// The manifest object `name` holds, `bytes`.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is damaged or malformed.
    pub(crate) fn decode(name: &str, bytes: &[u8]) -> Result<Manifest> {
        let (declared, body) = unframe_declared(Framed::Manifest, name, bytes)?;
        let mut r = Reader::new(body, "store manifest");
        let (seq, epoch, next_file) = (r.u64()?, r.u32()?, r.u64()?);
        let dirs = (0..r.u32()?).map(|_| r.str().map(PathBuf::from)).collect::<Result<_>>()?;
        let origins = get_table(&mut r)?;
        let mut files = BTreeMap::new();
        for _ in 0..r.u32()? {
            let path = PathBuf::from(r.str()?);
            let (id, size) = (r.u64()?, r.u64()?);
            let leaves = get_leaves(&mut r, &origins)?;
            files.insert(path, FileEntry { id, size, leaves });
        }
        let pins = (0..r.u32()?).map(|_| Ok(Pin { copy: PathBuf::from(r.str()?), through: r.u64()? })).collect::<Result<_>>()?;
        let kept = (0..r.u32()?)
            .map(|_| {
                let (through, start, manifest) = (r.u64()?, r.u64()?, r.u64()?);
                Ok(Kept { through, start, seq: manifest, wall: r.u64()?.cast_signed(), taken: r.u64()?.cast_signed() })
            })
            .collect::<Result<_>>()?;
        let journal = if declared.requires & STORE_JOURNALED == 0 { None } else { Some(Mark { id: r.str()?, covered: r.u64()? }) };
        r.finish()?;
        Ok(Manifest { seq, epoch, next_file, dirs, files, pins, kept, journal })
    }
}

/// Writes `leaves`.
fn put_leaves(out: &mut Vec<u8>, table: &mut Table, leaves: &Leaves) {
    match leaves {
        Leaves::Inline(refs) => {
            out.put_u8(INLINE);
            table.put_refs(out, refs);
        }
        Leaves::Rooted(root) => {
            out.put_u8(ROOTED);
            out.put_u32(table.add(&root.origin));
            out.put_u64(root.ver);
        }
    }
}

/// The leaves read, of `origins`.
fn get_leaves(r: &mut Reader<'_>, origins: &[std::sync::Arc<super::keys::Origin>]) -> Result<Leaves> {
    match r.u8()? {
        INLINE => Ok(Leaves::Inline(get_refs(r, origins)?)),
        ROOTED => {
            let n = usize::try_from(r.u32()?).unwrap_or(usize::MAX);
            let origin = origins.get(n).ok_or_else(|| r.corrupt("a root names no origin"))?;
            Ok(Leaves::Rooted(Ref { origin: std::sync::Arc::clone(origin), ver: r.u64()? }))
        }
        _ => Err(r.corrupt("a file's leaves are neither inline nor rooted")),
    }
}

/// \[DESIGN\] A checkpoint as its object holds it (RULES.md D1537). Its
/// name keeps the position of the database's own log stream, and its body
/// names each stream's (`log/streams.rs`, RULES.md D1643).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckpointObject {
    /// The manifest of its files.
    pub(crate) seq: u64,
    /// The position it holds every change of the database's own log
    /// before, and where recovery from it reads that log from.
    pub(crate) own: (Lsn, Lsn),
    /// The other log streams, as found.
    pub(crate) streams: Vec<StreamPositions>,
    /// The wall time of its last commit.
    pub(crate) wall: i64,
    /// The highest transaction id and, apart, the highest commit timestamp
    /// it had given (RULES.md D1644).
    pub(crate) highest: (u64, u64),
    /// Its image (`db/image.rs`).
    pub(crate) image: Vec<u8>,
}

impl CheckpointObject {
    /// It, framed.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.put_u64(self.seq);
        put_streams(&mut out, self.own, &self.streams);
        out.put_u64(self.wall.cast_unsigned());
        out.put_u64(self.highest.0);
        out.put_u64(self.highest.1);
        out.put_bytes(&self.image);
        frame(Framed::Checkpoint, &out)
    }

    /// The checkpoint object `name` holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is damaged or malformed.
    pub(crate) fn decode(name: &str, bytes: &[u8]) -> Result<CheckpointObject> {
        let mut r = Reader::new(unframe(Framed::Checkpoint, name, bytes)?, "store checkpoint");
        let seq = r.u64()?;
        let (own, streams) = get_streams(&mut r)?;
        let (wall, highest) = (r.u64()?.cast_signed(), (r.u64()?, r.u64()?));
        let image = r.bytes()?.to_vec();
        r.finish()?;
        Ok(CheckpointObject { seq, own, streams, wall, highest, image })
    }
}

/// \[DESIGN\] What a copy branched from (RULES.md D1539).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    /// The parent's directory.
    pub parent: PathBuf,
    /// The parent's checkpoint the copy's files are as of.
    pub checkpoint: u64,
    /// The last record of the parent's the copy holds, its branch point.
    pub branch: u64,
    /// The copy's timeline (RULES.md D165).
    pub timeline: u32,
    /// When it was made, in microseconds from 1970.
    pub wall: i64,
    /// The object of the parent's records it is recovered with.
    pub log: String,
    /// \[EXTENSION\] Of a cluster's range restored in place, the order
    /// its compute node gave, by which its page node claims the range again
    /// as the restore is finished (RULES.md D3750, D3752). Empty of a copy,
    /// and of a descriptor written without one, which ends at `log`.
    pub order: Vec<u8>,
}

impl Descriptor {
    /// It, framed.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.put_str(&path_str(&self.parent));
        out.put_u64(self.checkpoint);
        out.put_u64(self.branch);
        out.put_u32(self.timeline);
        out.put_u64(self.wall.cast_unsigned());
        out.put_str(&self.log);
        out.put_bytes(&self.order);
        frame(Framed::Descriptor, &out)
    }

    /// The descriptor object `name` holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is damaged or malformed.
    pub(crate) fn decode(name: &str, bytes: &[u8]) -> Result<Descriptor> {
        let mut r = Reader::new(unframe(Framed::Descriptor, name, bytes)?, "store copy descriptor");
        let parent = PathBuf::from(r.str()?);
        let (checkpoint, branch, timeline, wall) = (r.u64()?, r.u64()?, r.u32()?, r.u64()?.cast_signed());
        let log = r.str()?;
        let order = if r.at_end() { Vec::new() } else { r.bytes()?.to_vec() };
        r.finish()?;
        Ok(Descriptor { parent, checkpoint, branch, timeline, wall, log, order })
    }
}

// Unit tests of the encodings (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::store::keys::Origin;
    use std::sync::Arc;

    fn manifest() -> Manifest {
        let origin = Arc::new(Origin { space: "s".into(), file: 1 });
        let leaf = Ref { origin: Arc::clone(&origin), ver: 4 };
        let mut files = BTreeMap::new();
        files.insert(PathBuf::from("data"), FileEntry { id: 1, size: 10, leaves: Leaves::Inline(vec![Some(leaf.clone()), None]) });
        files.insert(PathBuf::from("log/a"), FileEntry { id: 2, size: 0, leaves: Leaves::Rooted(leaf) });
        Manifest {
            seq: 3,
            epoch: 2,
            next_file: 3,
            dirs: [PathBuf::from("log")].into_iter().collect(),
            files,
            pins: vec![Pin { copy: PathBuf::from("/c"), through: 9 }],
            kept: vec![Kept { through: 9, start: 8, seq: 2, wall: -1, taken: 7 }],
            journal: None,
        }
    }

    /// Verifies: [DESIGN] RULES.md D1532, D1537, D1539, D3592, D3752. A
    /// manifest, one naming a journal, a checkpoint and a descriptor read
    /// back as written, a descriptor with no order as one of none, and a
    /// manifest whose leaves are of no known form is refused with -916.
    #[test]
    fn manifests_checkpoints_and_descriptors_read_back() {
        assert_eq!(Manifest::decode("m", &manifest().encode()).unwrap(), manifest());
        let journaled = Manifest { journal: Some(Mark { id: "j1".into(), covered: 77 }), ..manifest() };
        assert_eq!(Manifest::decode("m", &journaled.encode()).unwrap(), journaled);
        let streams = vec![StreamPositions { stream: 2, through: Lsn(9), start: Lsn(8) }];
        let checkpoint = CheckpointObject { seq: 1, own: (Lsn(3), Lsn(2)), streams, wall: -3, highest: (4, 6), image: vec![5] };
        assert_eq!(CheckpointObject::decode("k", &checkpoint.encode()).unwrap(), checkpoint);
        let descriptor =
            Descriptor { parent: "/p".into(), checkpoint: 1, branch: 2, timeline: 3, wall: 4, log: "l".into(), order: vec![5; 32] };
        assert_eq!(Descriptor::decode("p", &descriptor.encode()).unwrap(), descriptor);
        // One written without an order, ending at its records' object.
        let mut out = Vec::new();
        out.put_str("/p");
        out.put_u64(1);
        out.put_u64(2);
        out.put_u32(3);
        out.put_u64(4);
        out.put_str("l");
        let unordered = Descriptor { order: Vec::new(), ..descriptor };
        assert_eq!(Descriptor::decode("p", &frame(Framed::Descriptor, &out)).unwrap(), unordered);
        let mut bad = Vec::new();
        bad.put_u64(0);
        bad.put_u32(0);
        bad.put_u64(0);
        bad.put_u32(0);
        bad.put_u32(0);
        bad.put_u32(1);
        bad.put_str("f");
        bad.put_u64(0);
        bad.put_u64(0);
        bad.put_u8(7);
        assert_eq!(Manifest::decode("m", &frame(Framed::Manifest, &bad)).unwrap_err().code, crate::error::Code::Corrupt);
    }
}
