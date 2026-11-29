//! \[DESIGN\] A group written as an extent of a segment (RULES.md D1146).
//! A load's group is framed in memory as it is written, each page a block
//! of its own whose number is its offset within the extent. A head block
//! comes first at offset 0, so no page of it is page 0, which a chain
//! reads as none. The extent is appended to its segment and logged as it
//! is, so where it lands does not change its bytes. A page is read at the
//! extent's place in its segment plus its number.
//!
//! ```text
//! extent:  head block | each page, sealed, a block
//! head:    first id u64 | last id u64 | rows u32 | pages u32 |
//!          header u64 (the first page of the group's header) | length
//!          u64 (the extent's bytes) | XXH3-64 of the bytes after the head
//!          block u64
//! ```
//!
//! Every block carries its own digest, as a block file's does. The head
//! names the extent's length and the digest of all of it, so an extent
//! redone from its log record is known whole before it is appended.

use std::sync::{Arc, Mutex};

use super::corrupt;
use crate::bytes::{Put, Reader};
use crate::disk::block::{LEN_BYTES, frame_onto, framed_len};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::hash::HashFunction;
use crate::hash::xxhash::xxh3_64;
use crate::storage::RowId;
use crate::sync::{lock, poisoned};

/// Bytes of a head block's payload.
const HEAD: usize = 48;

/// What an extent's head says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    /// The group's least row id.
    pub first: RowId,
    /// Its greatest.
    pub last: RowId,
    /// Its rows.
    pub rows: u32,
    /// Its pages.
    pub pages: u32,
    /// The first page of its header.
    pub header: u64,
    /// The extent's bytes, its head's among them.
    pub length: u64,
}

/// \[DESIGN\] A group's extent as it is written. Its blocks are framed end
/// to end in one buffer, with its head's place kept for it, beside the
/// count of its pages.
pub struct Sink {
    hash: Arc<dyn HashFunction>,
    frames: Mutex<(Vec<u8>, u32)>,
}

impl Sink {
    /// An extent of no page yet, checksummed with `hash`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `hash` cannot frame a block.
    pub fn new(hash: Arc<dyn HashFunction>) -> Result<Sink> {
        let mut frames = Vec::new();
        frame_onto(&*hash, &[0; HEAD], &mut frames)?;
        Ok(Sink { hash, frames: Mutex::new((frames, 0)) })
    }

    /// The number the next page put takes, its place in the extent.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while putting a page, as the hash
    /// plug-in may have.
    pub fn next(&self) -> Result<u64> {
        Ok(u64::try_from(lock(&self.frames)?.0.len()).unwrap_or(u64::MAX))
    }

    /// Adds `sealed`, a page's bytes as stored, and gives its number, as
    /// `next` gave it before.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the page is longer than a block, or if a thread
    /// panicked while putting one.
    pub fn put(&self, sealed: &[u8]) -> Result<PageId> {
        let mut held = lock(&self.frames)?;
        let (frames, pages) = &mut *held;
        let at = u64::try_from(frames.len()).unwrap_or(u64::MAX);
        frame_onto(&*self.hash, sealed, frames)?;
        *pages = pages.saturating_add(1);
        Ok(PageId(at))
    }

    /// The extent with its head written, of the rows `first` to `last`,
    /// `rows` of them, its header beginning at page `header`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the head cannot be framed, or if a thread panicked
    /// while putting a page, so the extent may be half written.
    pub fn finish(self, (first, last, rows): (RowId, RowId, u32), header: PageId) -> Result<Vec<u8>> {
        let (mut frames, pages) = self.frames.into_inner().map_err(poisoned)?;
        let head_len = framed_len(&*self.hash, HEAD);
        let digest = xxh3_64(frames.get(head_len..).unwrap_or_default());
        let mut payload = Vec::with_capacity(HEAD);
        payload.put_u64(first);
        payload.put_u64(last);
        payload.put_u32(rows);
        payload.put_u32(pages);
        payload.put_u64(header.0);
        payload.put_u64(u64::try_from(frames.len()).unwrap_or(u64::MAX));
        payload.put_u64(digest);
        let mut head = Vec::with_capacity(head_len);
        frame_onto(&*self.hash, &payload, &mut head)?;
        frames.get_mut(..head_len).ok_or_else(|| corrupt("an extent is shorter than its head"))?.copy_from_slice(&head);
        Ok(frames)
    }
}

/// The head of `extent`, a whole extent checksummed with `hash`, if its
/// length and digest are its own.
///
/// # Errors
///
/// SQLCODE -916 if the extent is torn or not what its head says.
pub fn head_of(hash: &dyn HashFunction, extent: &[u8]) -> Result<Head> {
    let head_len = framed_len(hash, HEAD);
    let prefix = head_len.saturating_sub(HEAD).saturating_sub(LEN_BYTES);
    let payload = extent.get(prefix..prefix.saturating_add(HEAD)).ok_or_else(|| corrupt("an extent is shorter than its head"))?;
    let mut framed = Vec::with_capacity(head_len);
    frame_onto(hash, payload, &mut framed)?;
    if extent.get(..head_len) != Some(&framed[..]) {
        return Err(corrupt("an extent's head fails its checksum"));
    }
    let mut r = Reader::new(payload, "an extent's head");
    let head = Head { first: r.u64()?, last: r.u64()?, rows: r.u32()?, pages: r.u32()?, header: r.u64()?, length: r.u64()? };
    let digest = r.u64()?;
    let whole = usize::try_from(head.length).ok().filter(|&n| n == extent.len() && n >= head_len);
    let rest = whole.and_then(|_| extent.get(head_len..)).ok_or_else(|| corrupt("an extent is not as long as its head says"))?;
    if xxh3_64(rest) != digest {
        return Err(corrupt("an extent fails its digest"));
    }
    Ok(head)
}

#[cfg(test)]
mod tests;
