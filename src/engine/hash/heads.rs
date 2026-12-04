//! \[DESIGN\] The first page of each bucket of a hash table opened is read
//! from its directory a segment at a time, as a bucket of the segment is
//! first used, not as the table opens (RULES.md D1497). The directory holds
//! a page number for each bucket, so reading it whole as the table opened
//! would read more the larger the index, and a database would take longer
//! to open the more it held.
//!
//! A segment of `SEGMENT` buckets is read from the directory pages the
//! table was opened with, for the buckets it then had and still has. Each
//! change of a bucket's first page reads its segment first, so a segment
//! read holds no change it would lose, and the directory pages it reads
//! are as they were opened, as a write of one reads the segments of its
//! buckets first. Two calls that read a segment at once both read the same
//! pages, and one's segment is kept.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{HashTable, SEGMENT, WORD, corrupt};
use crate::disk::pager::PageId;
use crate::error::Result;

impl HashTable {
    /// The first pages of segment `k`'s buckets, read now if they are not
    /// yet.
    #[inline]
    pub(super) fn slots(&self, k: usize) -> Result<&[AtomicU64]> {
        if let Some(slots) = self.heads.get(k).and_then(|cell| cell.get()) {
            return Ok(slots);
        }
        self.slots_read(k)
    }

    /// Segment `k`'s first pages read from the directory, once, as a bucket
    /// of it is first used. It is cold and out of line, so `slots` and
    /// `head` stay small enough to be inlined into every look up (RULES.md
    /// D2905).
    #[cold]
    #[inline(never)]
    fn slots_read(&self, k: usize) -> Result<&[AtomicU64]> {
        let cell = self.heads.get(k).ok_or_else(|| corrupt(&format!("it has no segment {k}")))?;
        if let Some(slots) = cell.get() {
            return Ok(slots);
        }
        let read = self.stored_heads(k)?;
        Ok(cell.get_or_init(|| read))
    }

    /// Segment `k`'s first pages as the directory the table was opened with
    /// holds them, of the buckets it had then and still has, 0 of the rest.
    fn stored_heads(&self, k: usize) -> Result<Box<[AtomicU64]>> {
        let slots: Box<[AtomicU64]> = (0..SEGMENT).map(|_| AtomicU64::new(0)).collect();
        let per_page = self.capacity.checked_div(WORD).unwrap_or(1).max(1);
        let (pages, opened) = (&self.stored.0, self.stored.1);
        let first = k.saturating_mul(SEGMENT);
        let had = usize::try_from(opened.min(self.current().buckets())).unwrap_or(usize::MAX);
        let end = first.saturating_add(SEGMENT).min(had);
        let mut b = first;
        while b < end {
            let d = b.checked_div(per_page).unwrap_or(0);
            let page = pages.get(d).ok_or_else(|| corrupt(&format!("its directory has no page {d}")))?;
            let read = self.pool.read(self.file, page.0)?;
            let (words, _) = read.as_chunks::<WORD>();
            let last = end.min(d.saturating_add(1).saturating_mul(per_page));
            for at in b..last {
                let word = words
                    .get(at.saturating_sub(d.saturating_mul(per_page)))
                    .ok_or_else(|| corrupt(&format!("its directory page {} holds no first page of bucket {at}", page.0)))?;
                if let Some(slot) = slots.get(at.saturating_sub(first)) {
                    slot.store(u64::from_le_bytes(*word), Ordering::Release);
                }
            }
            b = last;
        }
        Ok(slots)
    }

    /// The segment and place in it of bucket `b`.
    #[inline]
    fn placed(b: u64) -> Option<(usize, usize)> {
        let b = usize::try_from(b).ok()?;
        Some((b.checked_div(SEGMENT)?, b.checked_rem(SEGMENT)?))
    }

    /// The first page of bucket `b`.
    #[inline]
    pub(super) fn head(&self, b: u64) -> Result<PageId> {
        let missing = || corrupt(&format!("it has no bucket {b}"));
        let (k, at) = Self::placed(b).ok_or_else(missing)?;
        let slot = self.slots(k)?.get(at).ok_or_else(missing)?;
        Ok(PageId(slot.load(Ordering::Acquire)))
    }

    /// Sets the first page of bucket `b`, its segment read first.
    pub(super) fn set_head(&self, b: u64, page: PageId) -> Result<()> {
        let missing = || corrupt(&format!("it has no bucket {b}"));
        let (k, at) = Self::placed(b).ok_or_else(missing)?;
        self.slots(k)?.get(at).ok_or_else(missing)?.store(page.0, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
