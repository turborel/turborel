//! \[EXTENSION\] A backup's manifest (RULES.md D160, D161, D1629), in
//! format version 1. It says what the backup is and where in the log it
//! stands. It gives each file's length and chunks, each a digest and
//! whether this backup holds it. It is written last, so a backup without
//! one was never finished.
//!
//! It is a stream of blocks, so it is as long as its files ask, never
//! bounded by what one block holds. Its head comes first, then each file's
//! block, each followed by the runs of its chunks, every run full but its
//! last.
//!
//! ```text
//! head:  format u8 (MANIFEST_FORMAT) | id | kind u8 (1 full,
//!        2 incremental) | parent (empty for a full one) |
//!        timeline u32 | from u64 | through u64 | stop u64 |
//!        started i128 | ended i128 | label | records u64 | bytes u64 |
//!        files u64
//! file:  within | owner | length u64 | chunks u64
//! run:   count u32 (1 to RUN_CHUNKS), each: digest (CHUNK_DIGEST
//!        bytes) | present u8
//! ```
//!
//! `from` is the first record the backup's log holds, `through` its
//! checkpoint's position, `stop` the position after its last record.
//! Restored, it holds every transaction committed before `stop`. Times
//! are microseconds from 1970-01-01 00:00 UTC. Strings are a length u32
//! and UTF-8 bytes, integers little-endian (`bytes.rs`).

use super::BackupKind;
use crate::bytes::{Put, Reader, count_of};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_128_with_seed;
use crate::log::Lsn;

/// \[EXTENSION\] The format of a manifest this code writes and reads.
pub const MANIFEST_FORMAT: u8 = 1;

/// \[EXTENSION\] The bytes of a chunk's digest, an XXH3-128 (`hash/xxhash.rs`).
/// Two different chunks share one by accident with odds of 2^-128 (RULES.md
/// D160).
pub const CHUNK_DIGEST: usize = 16;

/// \[EXTENSION\] The seed of the chunks' digests, 0.
const SEED: u64 = 0;

/// \[EXTENSION\] The most chunks a run of a manifest holds, 65,536, the
/// chunks of 4 GiB of a file in a block of a little over a piece
/// (`PIECE_BYTES`), so the manifest of a file of any size is written and
/// read a piece at a time (RULES.md D1629).
pub const RUN_CHUNKS: usize = 1 << 16;

/// The bytes of a chunk as a run lists it, its digest and its flag.
const CHUNK_LISTED: usize = CHUNK_DIGEST + 1;

/// The digest of chunk `bytes`.
pub fn chunk_digest(bytes: &[u8]) -> [u8; CHUNK_DIGEST] {
    xxh3_128_with_seed(bytes, SEED).to_be_bytes()
}

/// \[EXTENSION\] A chunk of a file, as a manifest lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    /// Its digest (`chunk_digest`).
    pub digest: [u8; CHUNK_DIGEST],
    /// Whether this backup holds it; if not, a backup it follows does.
    pub present: bool,
}

/// \[EXTENSION\] A file of a backup, as its manifest lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    /// Where it is within the database's directory, its parts separated
    /// by `/`.
    pub within: String,
    /// Whose it is, as INFORMATION_SCHEMA.FILES names it.
    pub owner: String,
    /// Its length in bytes.
    pub length: u64,
    /// Its chunks, in order.
    pub chunks: Vec<Chunk>,
}

/// \[EXTENSION\] A backup's manifest, as the module's documentation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The backup's id.
    pub id: String,
    /// Full or incremental.
    pub kind: BackupKind,
    /// The id of the backup it follows, empty if full.
    pub parent: String,
    /// The timeline of the database it was taken of (RULES.md D165).
    pub timeline: u32,
    /// The first record its log holds.
    pub from: Lsn,
    /// Its checkpoint's position.
    pub through: Lsn,
    /// The position after its last record.
    pub stop: Lsn,
    /// When it began.
    pub started: i64,
    /// When it ended.
    pub ended: i64,
    /// Its label, given as it was taken.
    pub label: String,
    /// The records its log holds.
    pub records: u64,
    /// The bytes of its objects but the manifest.
    pub bytes: u64,
    /// Its files.
    pub files: Vec<ManifestFile>,
}

/// A count of `what` as the archive's history writes it, in a u32.
///
/// # Errors
///
/// SQLCODE -900 if it has more than a u32 holds.
pub(crate) fn count(n: usize, what: &str) -> Result<u32> {
    u32::try_from(n).map_err(|_| {
        SqlError::new(Code::Unsupported, format!("[EXTENSION] RULES.md D161: {n} {what} are more than a backup's format can count"))
    })
}

impl Manifest {
    /// Writes it as its blocks, each handed to `put` in order.
    ///
    /// # Errors
    ///
    /// As `put` fails.
    pub fn write(&self, mut put: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut head = vec![MANIFEST_FORMAT];
        head.put_str(&self.id);
        head.put_u8(self.kind.code());
        head.put_str(&self.parent);
        head.put_u32(self.timeline);
        for position in [self.from, self.through, self.stop] {
            head.put_u64(position.0);
        }
        head.put_i128(i128::from(self.started));
        head.put_i128(i128::from(self.ended));
        head.put_str(&self.label);
        head.put_u64(self.records);
        head.put_u64(self.bytes);
        head.put_u64(wide(self.files.len()));
        put(&head)?;
        for file in &self.files {
            let mut block = Vec::new();
            block.put_str(&file.within);
            block.put_str(&file.owner);
            block.put_u64(file.length);
            block.put_u64(wide(file.chunks.len()));
            put(&block)?;
            for run in file.chunks.chunks(RUN_CHUNKS) {
                let mut listed = Vec::with_capacity(run.len().saturating_mul(CHUNK_LISTED).saturating_add(4));
                listed.put_u32(count_of(run.len()));
                for chunk in run {
                    listed.extend_from_slice(&chunk.digest);
                    listed.put_u8(u8::from(chunk.present));
                }
                put(&listed)?;
            }
        }
        Ok(())
    }

    /// The manifest whose blocks `next` gives in order, none past its end.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are malformed, of another format, or end
    /// before it or past it. As `next` fails.
    pub fn read(mut next: impl FnMut() -> Result<Option<Vec<u8>>>) -> Result<Manifest> {
        let head = next()?.ok_or_else(|| ended("its head"))?;
        let mut r = Reader::new(&head, "a backup's manifest");
        let format = r.u8()?;
        if format != MANIFEST_FORMAT {
            return Err(SqlError::new(
                Code::Corrupt,
                format!("[EXTENSION] RULES.md D161: a manifest of format {format}, and only {MANIFEST_FORMAT} is known"),
            ));
        }
        let id = r.str()?;
        let kind = BackupKind::of(r.u8()?).ok_or_else(|| r.corrupt("its kind is unknown"))?;
        let (parent, timeline) = (r.str()?, r.u32()?);
        let (from, through, stop) = (Lsn(r.u64()?), Lsn(r.u64()?), Lsn(r.u64()?));
        let started = i64::try_from(r.i128()?).map_err(|_| r.corrupt("its start is out of range"))?;
        let ended_at = i64::try_from(r.i128()?).map_err(|_| r.corrupt("its end is out of range"))?;
        let (label, records, bytes_written, count) = (r.str()?, r.u64()?, r.u64()?, r.u64()?);
        r.finish()?;
        let mut files = Vec::new();
        for _ in 0..count {
            files.push(file(&mut next)?);
        }
        if next()?.is_some() {
            return Err(SqlError::new(Code::Corrupt, "[EXTENSION] RULES.md D1629: a backup's manifest holds a block past its last file's"));
        }
        Ok(Manifest {
            id,
            kind,
            parent,
            timeline,
            from,
            through,
            stop,
            started,
            ended: ended_at,
            label,
            records,
            bytes: bytes_written,
            files,
        })
    }
}

/// `n` as a manifest's u64 count.
fn wide(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The error of a manifest that ends before `what`.
fn ended(what: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[EXTENSION] RULES.md D1629: a backup's manifest ends before {what}"))
}

/// A file of a manifest, its block then its runs read from `next`.
fn file(next: &mut impl FnMut() -> Result<Option<Vec<u8>>>) -> Result<ManifestFile> {
    let block = next()?.ok_or_else(|| ended("a file"))?;
    let mut r = Reader::new(&block, "a backup's manifest");
    let (within, owner, length, count) = (r.str()?, r.str()?, r.u64()?, r.u64()?);
    r.finish()?;
    let mut chunks = Vec::new();
    let mut left = count;
    while left > 0 {
        let run = next()?.ok_or_else(|| ended("a file's chunks"))?;
        let mut runs = Reader::new(&run, "a backup's manifest");
        let listed = u64::from(runs.u32()?);
        if listed != left.min(wide(RUN_CHUNKS)) {
            return Err(runs.corrupt("a run of chunks is not as long as its file's count asks"));
        }
        for _ in 0..listed {
            let digest = <[u8; CHUNK_DIGEST]>::try_from(runs.take(CHUNK_DIGEST)?).map_err(|_| runs.corrupt("a chunk's digest is short"))?;
            let present = match runs.u8()? {
                0 => false,
                1 => true,
                _ => return Err(runs.corrupt("a chunk is neither present nor absent")),
            };
            chunks.push(Chunk { digest, present });
        }
        runs.finish()?;
        left = left.saturating_sub(listed);
    }
    Ok(ManifestFile { within, owner, length, chunks })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The blocks `m` is written as.
    fn blocks(m: &Manifest) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        m.write(|b| {
            out.push(b.to_vec());
            Ok(())
        })
        .unwrap();
        out
    }

    /// The manifest `blocks` read.
    fn read(blocks: &[Vec<u8>]) -> Result<Manifest> {
        let mut each = blocks.iter().cloned();
        Manifest::read(|| Ok(each.next()))
    }

    /// A manifest of one file of `chunks` chunks, every third absent.
    fn manifest(chunks: usize) -> Manifest {
        let chunk = |n: usize| Chunk { digest: chunk_digest(&n.to_le_bytes()), present: !n.is_multiple_of(3) };
        let file = ManifestFile { within: "data".into(), owner: "DATABASE".into(), length: 4, chunks: (0..chunks).map(chunk).collect() };
        Manifest {
            id: "B1".into(),
            kind: BackupKind::Incremental,
            parent: "B0".into(),
            timeline: 2,
            from: Lsn(5),
            through: Lsn(6),
            stop: Lsn(9),
            started: -1,
            ended: 7,
            label: "nightly".into(),
            records: 3,
            bytes: 100,
            files: vec![file, ManifestFile { within: "log".into(), owner: "LOG".into(), length: 0, chunks: Vec::new() }],
        }
    }

    /// Verifies: [EXTENSION] RULES.md D161, D1629, the manifest. Version 1
    /// round trips as its head, each file's block and its runs, and
    /// another version, a bad presence flag, a manifest cut short or one
    /// with a block past its end is refused with -916.
    #[test]
    fn manifests_round_trip_and_other_formats_are_refused() {
        let m = manifest(1);
        let written = blocks(&m);
        assert_eq!(written.len(), 4, "a head, two files and one run");
        assert_eq!(read(&written).unwrap(), m);
        let mut other = written.clone();
        other[0][0] = 2;
        assert_eq!(read(&other).err().map(|e| e.code), Some(Code::Corrupt));
        let mut flag = written.clone();
        let last = flag[2].len() - 1;
        flag[2][last] = 9;
        assert_eq!(read(&flag).err().map(|e| e.code), Some(Code::Corrupt));
        assert_eq!(read(&written[..3]).err().map(|e| e.code), Some(Code::Corrupt), "cut short");
        let mut more = written;
        more.push(more[3].clone());
        assert_eq!(read(&more).err().map(|e| e.code), Some(Code::Corrupt), "a block past its end");
        assert_ne!(chunk_digest(b"page"), chunk_digest(b"pagf"));
    }

    /// Verifies: [EXTENSION] RULES.md D1629. A file of more chunks than a
    /// run holds is listed in full runs and a last part run, and reads back
    /// whole; a part run before a full one is refused.
    #[test]
    fn a_file_of_many_runs_reads_back() {
        let m = manifest(2 * RUN_CHUNKS + 5);
        let written = blocks(&m);
        assert_eq!(written.len(), 6, "a head, two files and three runs");
        assert!(written.iter().all(|b| b.len() <= RUN_CHUNKS * CHUNK_LISTED + 4));
        assert_eq!(read(&written).unwrap(), m);
        let mut short = written;
        short.swap(3, 4);
        assert_eq!(read(&short).err().map(|e| e.code), Some(Code::Corrupt), "the part run before a full one");
    }

    /// Verifies: [EXTENSION] RULES.md D1629. A file's count of chunks is
    /// read whole past what a u32 holds, so a file block claiming 2^32 + 1
    /// chunks asks for a full run first, and is refused only as its runs
    /// end, not taken as one chunk.
    #[test]
    fn a_count_of_chunks_past_a_u32_is_read_whole() {
        let mut written = blocks(&manifest(1));
        written.truncate(2);
        let count = written[1].len() - 8;
        written[1][count..].copy_from_slice(&((1_u64 << 32_u32) + 1).to_le_bytes());
        let full = blocks(&manifest(RUN_CHUNKS))[2].clone();
        written.push(full);
        let refused = read(&written).unwrap_err();
        assert!(refused.msg.contains("ends before a file's chunks"), "{}", refused.msg);
    }
}
