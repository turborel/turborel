//! \[DESIGN\] Blocks read and written over by a reader that knows them
//! (RULES.md D30, D471). Such a reader is a shadow file's side file. It
//! knows where each block is and how long, and checks the content where it
//! is used, as the file's own bytes are. Its blocks are still framed and
//! checked as any other, so a crash's torn block is found as the file is
//! opened.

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
