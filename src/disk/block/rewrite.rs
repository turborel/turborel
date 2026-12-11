//! \[DESIGN\] A block file's blocks written again where they are, then
//! synced (RULES.md D4320). After a failed sync a page cache may mark the
//! pages it was writing clean while it still holds them, so they read back
//! whole, and a later sync succeeds without writing them (Rebello and
//! others, "Can Applications Recover from fsync Failures?", USENIX ATC
//! 2020). The cache outlives the process, so a file opened again reads
//! them too. A write marks a page dirty again whatever it holds, so the
//! blocks written again and synced are durable, as they read, or the sync
//! fails.

use super::{BlockFile, BlockId, HEADER_LEN};
use crate::disk::io::Durability;
use crate::error::Result;

/// \[DESIGN\] Bytes read and written again at a time, so a rewrite holds a
/// bounded buffer. It is larger than a log's buffer (`LOG_BUFFER`), so a
/// segment's chunk goes to its file as it is written.
const REWRITE_CHUNK: u64 = 1024 * 1024;

impl BlockFile {
    /// Writes the blocks from `from` to the end again, each byte as it
    /// reads, then syncs the file as `durability` says. Nothing is written
    /// or synced if no block lies past `from`.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the file cannot be read, written or synced.
    pub(crate) fn rewrite_from(&self, from: BlockId, durability: Durability) -> Result<()> {
        let end = self.end().0;
        let mut at = from.0.max(HEADER_LEN);
        if at >= end {
            return Ok(());
        }
        let mut chunk = Vec::new();
        while at < end {
            let len = end.saturating_sub(at).min(REWRITE_CHUNK);
            chunk.resize(usize::try_from(len).unwrap_or(usize::MAX), 0);
            self.file.read_exact_at(&mut chunk, at)?;
            self.file.write_all_at(&chunk, at)?;
            at = at.saturating_add(len);
        }
        self.sync(durability)
    }
}
