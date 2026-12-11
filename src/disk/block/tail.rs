//! \[DESIGN\] What follows the valid blocks of a block file as it opens
//! (RULES.md D25, D30). A write a crash interrupted is cut off. Damage is
//! refused.
//!
//! The valid blocks end at the first block that is incomplete or fails its
//! checksum. The bytes after it are scanned for a valid block that follows
//! (`Recovery::follows`). At each offset the scan looks for a length within
//! the limit, a trailing length that matches it, and a digest that matches
//! the payload. It reads a chunk at a time, so it holds a bounded buffer
//! whatever the file's size. If no block follows, the bytes are a torn end.
//!
//! If one follows, the file holds blocks past the invalid ones. A crash
//! leaves that only if the writes before them never reached the disk while
//! theirs did, as the system may write a file's pages back in any order
//! before a sync. A write that never reached the disk leaves zeros, which
//! a file grown only by appends held there before. So the invalid bytes
//! show an interrupted write (`Recovery::interrupted`) in three cases. A
//! sector they overlap reads as zeros, or they end in a zero length as a
//! block's write cut short ahead of one written does, or the block they
//! begin with runs past the end of the file. Valid blocks after invalid
//! bytes that show no interrupted write are damage. Blocks once whole have
//! changed, and cutting would lose them with what follows, so the file is
//! refused unchanged (SQLCODE -916).
//!
//! A side file (`disk/shadow.rs`) has blocks written over, which this does
//! not expect, so it judges `follows` by its commit block instead. A file
//! filled ahead with zeros (`fill.rs`) ends in them. The bytes after its
//! valid blocks are judged only up to its last byte that is not zero,
//! because the zeros after that are its fill. Zeros alone after its valid
//! blocks are no tail at all and are kept as its fill.

use std::path::Path;

use super::format::{self, HEADER_BYTES, HEADER_LEN, LEN_BYTES};
use super::{BlockFile, BlockId, BlockOptions, Found, ReadWith, TailPolicy};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::error::{Code, Result, SqlError};

/// \[DESIGN\] The unit a write reaches the disk in, or does not. It is a
/// sector of 512 bytes, the smallest a disk writes. A larger sector is made
/// of these.
const SECTOR: u64 = 512;
/// \[DESIGN\] Bytes read at a time scanning invalid bytes, a multiple of
/// `SECTOR`.
const SCAN_CHUNK: u64 = 64 * 1024;

/// What opening a block file found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recovery {
    /// The end of the last valid block, where the next block goes.
    pub end: BlockId,
    /// Bytes after it that were cut off.
    pub cut: u64,
    /// The first valid block after those bytes, if one follows them.
    pub follows: Option<BlockId>,
    /// Whether those bytes show a write a crash interrupted. The signs are a
    /// sector of zeros never written, a zero length ending them, or a block
    /// running past the end of the file, as the module says.
    pub interrupted: bool,
}

impl Recovery {
    /// Whether the file is damaged, so a valid block follows invalid bytes
    /// that show no interrupted write. It gives the offset of that block if
    /// so.
    pub fn damage(&self) -> Option<BlockId> {
        self.follows.filter(|_| !self.interrupted)
    }
}

/// The error for a file at `path` damaged as `recovery` says, a valid block
/// following invalid bytes at `next`.
pub(crate) fn damaged(path: &Path, recovery: &Recovery, next: BlockId) -> SqlError {
    SqlError::new(
        Code::Corrupt,
        format!(
            "[DESIGN] {} is damaged at offset {}: the bytes there are not a valid block, but a valid block follows at offset {}, so it is not opened, and nothing of it is cut",
            path.display(),
            recovery.end.0,
            next.0
        ),
    )
}

/// \[DESIGN\] Whether the block file at `path`, which failed to open with
/// `error`, is one a crash left half made. Such a file is not a block file
/// and is no longer than a block file's header. The header is synced
/// before any block goes in (`BlockFile::create`), so the file holds none.
pub(crate) fn half_made(fs: &dyn FileSystem, path: &Path, error: &SqlError) -> Result<bool> {
    if error.code != Code::Corrupt {
        return Ok(false);
    }
    Ok(fs.open(path, OpenMode::ReadOnly)?.size()? <= HEADER_LEN)
}

impl BlockFile {
    /// Opens the block file at `path` as `open_from` does, but cuts
    /// nothing. The file is taken to end at its last valid block, and
    /// `Recovery` says what follows. The caller cuts the tail (`cut_tail`)
    /// before appending, or drops the file unchanged.
    ///
    /// # Errors
    ///
    /// As `open_from`'s, but for a tail.
    pub(crate) fn open_uncut(
        fs: &dyn FileSystem,
        path: &Path,
        (hashes, encodings): ReadWith<'_>,
        options: BlockOptions,
        from: BlockId,
    ) -> Result<(BlockFile, Recovery)> {
        let file = fs.open(path, OpenMode::ReadWrite)?;
        let size = file.size()?;
        let mut header = vec![0; HEADER_BYTES];
        file.read_exact_at(&mut header, 0).map_err(|e| {
            SqlError::new(Code::Corrupt, format!("[DESIGN] {} is too short to be a block file: {}", path.display(), e.described()))
        })?;
        let format::Header { hash, ids, owner } = format::read_header(&header, hashes, path)?;
        // [DESIGN] RULES.md D1641. A file of a log that knows whose it is
        // belongs to it, or is refused before anything of it is read.
        if let Some(expected) = options.owner {
            owner.check(expected, path)?;
        }
        let mut blocks = BlockFile::new(file, path, hash, options, size);
        blocks.pipeline = Pipeline::resolve(&ids, encodings, path)?;
        let end = blocks.valid_end(blocks.known(from, size)?, size)?;
        // The zeros ending a file filled ahead are its fill, not a tail.
        // What follows the blocks is judged as if the file ended before
        // them, as a file grown only by appends would.
        let written = if options.ahead > 0 { blocks.written_end(end, size)? } else { size };
        let cut = written.saturating_sub(end);
        let mut recovery = Recovery { end: BlockId(end), cut, follows: None, interrupted: false };
        if cut > 0 {
            // A block ends in its length, whose high bytes are zeros when it
            // is small. The tail is judged that far past the last byte that
            // is not zero.
            let slack = u64::try_from(LEN_BYTES.saturating_sub(1)).unwrap_or(0);
            let judged = if options.ahead > 0 { written.saturating_add(slack).min(size) } else { size };
            recovery.follows = blocks.next_valid(end, judged)?.map(BlockId);
            let stop = recovery.follows.map_or(judged, |b| b.0);
            recovery.interrupted =
                blocks.runs_past(end, judged)? || blocks.zero_end(end, stop)? || blocks.zero_sector(end, stop, judged)?;
        }
        if size > end {
            blocks.reset_end(end);
        }
        Ok((blocks, recovery))
    }

    /// Refuses a file whose tail `recovery` describes, opened under
    /// `policy`, if it must be. Any tail is refused under
    /// `TailPolicy::Refuse`, and damage under either.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is refused.
    pub(crate) fn refuse_tail(&self, recovery: &Recovery, policy: TailPolicy) -> Result<()> {
        if recovery.cut == 0 {
            return Ok(());
        }
        if let Some(next) = recovery.damage() {
            return Err(damaged(&self.path, recovery, next));
        }
        match policy {
            TailPolicy::Truncate => Ok(()),
            TailPolicy::Refuse => Err(SqlError::new(
                Code::Corrupt,
                format!(
                    "[DESIGN] the last {} bytes of {} are not valid blocks, and the tail policy is Refuse",
                    recovery.cut,
                    self.path.display()
                ),
            )),
        }
    }

    /// Cuts the tail `recovery` describes off the file, durably, before
    /// any append. A later crash could otherwise bring back old blocks
    /// after the new ones.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the file cannot be cut or synced.
    pub(crate) fn cut_tail(&self, recovery: &Recovery) -> Result<()> {
        if recovery.cut == 0 {
            return Ok(());
        }
        self.file.set_size(recovery.end.0)?;
        self.filled_to(recovery.end.0);
        self.file.sync(Durability::Full)
    }

    /// The payload of the valid block that ends the file, if one does,
    /// whatever lies before it. It is found by stepping back from the end,
    /// past any invalid bytes `valid_end` stopped at.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the file cannot be read.
    pub(crate) fn last_block(&self) -> Result<Option<Vec<u8>>> {
        let size = self.file.size()?;
        let start = match self.before(BlockId(size)) {
            Ok(Some(start)) => start,
            Ok(None) => return Ok(None),
            Err(e) => return if e.code == Code::Corrupt { Ok(None) } else { Err(e) },
        };
        let mut payload = Vec::new();
        Ok(match self.block_at(start.0, size, &mut payload)? {
            Found::Block(_) => Some(self.pipeline.decode(0, &payload)?.into_owned()),
            Found::Invalid(_) => None,
        })
    }

    /// The offset of the first valid block after `after`, before `size`.
    fn next_valid(&self, after: u64, size: u64) -> Result<Option<u64>> {
        let mut window = Vec::new();
        let mut scratch = Vec::new();
        let mut chunk = after.saturating_add(1);
        // Each window holds a chunk's offsets and a first read's bytes past
        // them, so a small block is checked from it.
        let ahead = u64::try_from(super::FIRST_READ).unwrap_or(u64::MAX);
        while chunk < size {
            let span = size.saturating_sub(chunk).min(SCAN_CHUNK.saturating_add(ahead));
            window.resize(usize::try_from(span).unwrap_or(usize::MAX), 0);
            self.file.read_exact_at(&mut window, chunk)?;
            let stop = size.min(chunk.saturating_add(SCAN_CHUNK));
            for (i, at) in (chunk..stop).enumerate() {
                if self.valid_at(&window, i, (at, size), &mut scratch)? {
                    return Ok(Some(at));
                }
            }
            chunk = stop;
        }
        Ok(None)
    }

    /// Whether a valid block starts at `at`, of a file of `size` bytes,
    /// whose bytes from there `window` holds from `i`. The block is checked
    /// in the window when it lies wholly in it, and else read.
    fn valid_at(&self, window: &[u8], i: usize, (at, size): (u64, u64), scratch: &mut Vec<u8>) -> Result<bool> {
        let Some(len) = format::le_u32(window, i) else { return Ok(false) };
        let digest_len = self.hash.digest_len();
        let frame = format::frame_len(usize::try_from(len).unwrap_or(usize::MAX), digest_len);
        if len > self.options.max_block || u64::try_from(frame).unwrap_or(u64::MAX) > size.saturating_sub(at) {
            return Ok(false);
        }
        let prefix = LEN_BYTES.saturating_add(digest_len);
        if let Some(bytes) = window.get(i..i.saturating_add(frame)) {
            let digest = bytes.get(LEN_BYTES..prefix).unwrap_or_default();
            return Ok(format::verify(&*self.hash, len, digest, bytes.get(prefix..).unwrap_or_default()));
        }
        Ok(matches!(self.block_at(at, size, scratch)?, Found::Block(_)))
    }

    /// Whether the block at `at` runs past `size`, the end of the file. Its
    /// length is within the limit, but its bytes are not all written.
    fn runs_past(&self, at: u64, size: u64) -> Result<bool> {
        let prefix = u64::try_from(LEN_BYTES.saturating_add(self.hash.digest_len())).unwrap_or(u64::MAX);
        if size.saturating_sub(at) < prefix {
            return Ok(true);
        }
        let mut len = [0; LEN_BYTES];
        self.file.read_exact_at(&mut len, at)?;
        let len = u32::from_le_bytes(len);
        let frame = u64::try_from(format::frame_len(usize::try_from(len).unwrap_or(usize::MAX), self.hash.digest_len()));
        Ok(len <= self.options.max_block && frame.unwrap_or(u64::MAX) > size.saturating_sub(at))
    }

    /// Where the bytes written from `from` to `to` end, read a chunk at a
    /// time. That is after the last byte that is not zero, or at `from` if
    /// they are all zeros. The zeros after them are the fill of a file
    /// filled ahead (`fill.rs`).
    fn written_end(&self, from: u64, to: u64) -> Result<u64> {
        let mut chunk = from;
        let mut written = from;
        let mut buffer = Vec::new();
        while chunk < to {
            let span = to.saturating_sub(chunk).min(SCAN_CHUNK);
            buffer.resize(usize::try_from(span).unwrap_or(usize::MAX), 0);
            self.file.read_exact_at(&mut buffer, chunk)?;
            if let Some(last) = buffer.iter().rposition(|&b| b != 0) {
                written = chunk.saturating_add(u64::try_from(last).unwrap_or(u64::MAX)).saturating_add(1);
            }
            chunk = chunk.saturating_add(span);
        }
        Ok(written)
    }

    /// Whether the bytes from `from` to `to` end in a zero length, the
    /// trailing length of a block whose write was cut short.
    fn zero_end(&self, from: u64, to: u64) -> Result<bool> {
        let len = u64::try_from(LEN_BYTES).unwrap_or(u64::MAX);
        let Some(at) = to.checked_sub(len).filter(|&at| at >= from) else { return Ok(false) };
        let mut last = [0; LEN_BYTES];
        self.file.read_exact_at(&mut last, at)?;
        Ok(last == [0; LEN_BYTES])
    }

    /// Whether a sector overlapping the bytes from `from` to `to`, of a
    /// file of `size` bytes, reads as zeros, so was never written.
    fn zero_sector(&self, from: u64, to: u64, size: u64) -> Result<bool> {
        let mut chunk = from.saturating_sub(from.checked_rem(SECTOR).unwrap_or(0));
        // The end of the last sector overlapping them, or of the file.
        let past = to.checked_rem(SECTOR).map_or(0, |r| SECTOR.saturating_sub(r).checked_rem(SECTOR).unwrap_or(0));
        let limit = size.min(to.saturating_add(past));
        let mut buffer = Vec::new();
        while chunk < limit {
            let span = limit.saturating_sub(chunk).min(SCAN_CHUNK);
            buffer.resize(usize::try_from(span).unwrap_or(usize::MAX), 0);
            self.file.read_exact_at(&mut buffer, chunk)?;
            let sector = usize::try_from(SECTOR).unwrap_or(usize::MAX);
            // A sector read whole, or the file's last, shorter.
            if buffer.chunks(sector).any(|s| s.iter().all(|&b| b == 0)) {
                return Ok(true);
            }
            chunk = chunk.saturating_add(SCAN_CHUNK);
        }
        Ok(false)
    }
}
