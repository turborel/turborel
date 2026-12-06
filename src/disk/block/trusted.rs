//! \[DESIGN\] Blocks read and written over by a reader that knows them
//! (RULES.md D30, D471). Such a reader is a shadow file's side file. It
//! knows where each block is and how long, and checks the content where it
//! is used, as the file's own bytes are. Its blocks are still framed and
//! checked as any other, so a crash's torn block is found as the file is
//! opened.

use std::ops::Range;
use std::sync::atomic::Ordering;

use super::{BlockFile, BlockId, format};
use crate::error::{Code, Result, SqlError};

impl BlockFile {
    /// Where block `id`'s payload starts in the file.
    fn payload_start(&self, id: BlockId) -> u64 {
        let prefix = format::LEN_BYTES.saturating_add(self.hash.digest_len());
        id.0.saturating_add(u64::try_from(prefix).unwrap_or(u64::MAX))
    }

    /// The error for a block a caller asked for wrongly.
    fn misused(&self, id: BlockId, why: &str) -> SqlError {
        SqlError::new(Code::Api, format!("[DESIGN] the block at offset {} of {} {why}", id.0, self.path.display()))
    }

    /// Fills `out` from block `id`'s payload, from byte `within` of it,
    /// with one read and no check of the block. It is for a file of no
    /// pipeline whose reader appended the block, knows its length, and
    /// checks what it reads where it uses it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the file has a pipeline, or the bytes asked for lie
    /// past its appended blocks; SQLCODE -915 if the file cannot be read.
    pub fn read_payload_at(&self, id: BlockId, within: usize, out: &mut [u8]) -> Result<()> {
        let from = self.payload_start(id).saturating_add(u64::try_from(within).unwrap_or(u64::MAX));
        let to = from.saturating_add(u64::try_from(out.len()).unwrap_or(u64::MAX));
        if !self.pipeline.is_empty() || to > self.end.load(Ordering::Acquire) {
            return Err(self.misused(id, "is not one to read so"));
        }
        self.file.read_exact_at(out, from)
    }

    /// Fills `out` from the payloads of blocks `ids`, in order, each `was`
    /// bytes long, as `read_payload_at` fills it from one. Of each payload
    /// it takes the bytes past its first `skip`, and of the first only
    /// those from `within` past those. Blocks that lie end to end in the
    /// file, as blocks appended together do, are read with one read and
    /// their payloads' bytes copied out of it, as a system call costs more
    /// than copying a few blocks again (RULES.md D3842). Bytes of `out`
    /// past the blocks given are left as they were.
    ///
    /// # Errors
    ///
    /// As `read_payload_at`, and SQLCODE -910 if `skip` is not within a
    /// payload or `within` not within what is taken of the first.
    pub fn read_payloads_at(&self, ids: &[BlockId], was: usize, (skip, within): (usize, usize), out: &mut [u8]) -> Result<()> {
        let first = ids.first().copied().unwrap_or(BlockId(0));
        if skip.saturating_add(within) >= was && !out.is_empty() {
            return Err(self.misused(first, "is not one to read so"));
        }
        let step = u64::try_from(format::frame_len(was, self.hash.digest_len())).unwrap_or(u64::MAX);
        // Each block's piece, the bytes of `out` it fills and where in its
        // payload they start.
        let mut pieces = Vec::with_capacity(ids.len());
        let mut done = 0_usize;
        for (n, &id) in ids.iter().enumerate() {
            let from = if n == 0 { skip.saturating_add(within) } else { skip };
            let len = was.saturating_sub(from).min(out.len().saturating_sub(done));
            if len == 0 {
                break;
            }
            pieces.push((id, from, done..done.saturating_add(len)));
            done = done.saturating_add(len);
        }
        let mut rest = pieces.as_slice();
        while !rest.is_empty() {
            let after = |pair: &[(BlockId, usize, Range<usize>)]| matches!(pair, [a, b] if b.0.0 == a.0.0.saturating_add(step));
            let together = rest.windows(2).take_while(|pair| after(pair)).count().saturating_add(1);
            let (run, left) = rest.split_at(together.min(rest.len()));
            rest = left;
            let (Some((id, from, range)), Some((last, last_from, last_range))) = (run.first(), run.last()) else { break };
            if run.len() == 1 {
                self.read_payload_at(*id, *from, out.get_mut(range.clone()).unwrap_or_default())?;
                continue;
            }
            let at = |block: BlockId, within: usize| self.payload_start(block).saturating_add(u64::try_from(within).unwrap_or(u64::MAX));
            let start = at(*id, *from);
            let len = at(*last, last_from.saturating_add(last_range.len())).saturating_sub(start);
            let mut read = vec![0_u8; usize::try_from(len).unwrap_or_default()];
            self.read_payload_at(*id, *from, &mut read)?;
            for (block, piece_from, piece) in run {
                let offset = usize::try_from(at(*block, *piece_from).saturating_sub(start)).unwrap_or(usize::MAX);
                let bytes = read.get(offset..offset.saturating_add(piece.len()));
                if let (Some(bytes), Some(to)) = (bytes, out.get_mut(piece.clone())) {
                    to.copy_from_slice(bytes);
                }
            }
        }
        Ok(())
    }

    /// Writes `payload` over block `id`, whose payload its caller knows is
    /// `was` bytes long, as this one must be. A crash can tear it among
    /// valid blocks, which an append cannot, so this is for a file thrown
    /// away unless synced whole (`disk/shadow.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the file has a pipeline or the lengths differ;
    /// SQLCODE -915 if the block cannot be written, which leaves the file
    /// refusing appends, or an earlier write failed.
    pub fn overwrite(&self, id: BlockId, payload: &[u8], was: usize) -> Result<()> {
        self.overwrite_each(&[id], &[payload.to_vec()], was)
    }

    /// Writes each of `payloads` over the block at the same place in `ids`,
    /// as `overwrite` writes one, each `was` bytes long as before. Blocks
    /// that lie end to end in the file, as blocks appended together do, go
    /// in one write, so a page of several granules written over in a side
    /// file is one system call (RULES.md D3490).
    ///
    /// # Errors
    ///
    /// As `overwrite`, and SQLCODE -910 if `ids` and `payloads` differ in
    /// number. The blocks before a failed write are written over.
    pub fn overwrite_each(&self, ids: &[BlockId], payloads: &[Vec<u8>], was: usize) -> Result<()> {
        if !self.pipeline.is_empty() {
            return Err(self.misused(ids.first().copied().unwrap_or(BlockId(0)), "is in a file with a pipeline, so it is not overwritten"));
        }
        if let Some(id) = ids.iter().zip(payloads).find_map(|(id, p)| (p.len() != was).then_some(*id)) {
            return Err(self.misused(id, "is of another length"));
        }
        if ids.len() != payloads.len() {
            return Err(self.misused(ids.first().copied().unwrap_or(BlockId(0)), "is one of blocks not each given a payload"));
        }
        let step = u64::try_from(format::frame_len(was, self.hash.digest_len())).unwrap_or(u64::MAX);
        let mut frames = Vec::new();
        let (mut start, mut next) = (BlockId(0), 0_u64);
        for (id, payload) in ids.iter().zip(payloads) {
            if !frames.is_empty() && id.0 != next {
                self.write_frames(start, &frames)?;
                frames.clear();
            }
            if frames.is_empty() {
                start = *id;
            }
            format::frame_into(&*self.hash, payload, self.options.max_block, &mut frames)?;
            next = id.0.saturating_add(step);
        }
        if frames.is_empty() { Ok(()) } else { self.write_frames(start, &frames) }
    }

    /// Writes `frames`, whole blocks end to end, over the blocks from `at`.
    /// A failed write leaves the file refusing appends, as it may be torn.
    fn write_frames(&self, at: BlockId, frames: &[u8]) -> Result<()> {
        if self.failed.load(Ordering::SeqCst) {
            return Err(self.broken());
        }
        let written = self.file.write_all_at(frames, at.0);
        if written.is_err() {
            self.failed.store(true, Ordering::SeqCst);
            self.wake_all();
        }
        written
    }
}
