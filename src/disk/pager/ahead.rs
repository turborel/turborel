//! \[DESIGN\] Pages read ahead (RULES.md D30). Several pages of a pager
//! file are read in one read of the file, for the buffer pool's read-ahead
//! (`disk/buffer/pool/ahead.rs`). A read ahead guesses at the pages that
//! will be wanted. So a page it cannot take whole from the bytes read, as
//! `read` would give it, is left to `read`.

use std::sync::atomic::Ordering;

use super::format::{self, NONE};
use super::{PageId, Pager, add};
use crate::error::Result;

impl Pager {
    /// The contents of pages `ids`, in ascending order, read in one read of
    /// the file from the first to the last. Each is as `read` gives it. It
    /// is `None` for a page `read` would refuse, for one it would read more
    /// of the file for (its overflow pages), and for one never written.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the file cannot be read.
    pub fn read_ahead(&self, ids: &[PageId]) -> Result<Vec<Option<Vec<u8>>>> {
        let on_file = self.on_file.load(Ordering::Acquire);
        let first = ids.first().map(|id| id.0).filter(|&id| id < on_file);
        let last = ids.iter().map(|id| id.0).filter(|&id| id < on_file).max();
        let (Some(first), Some(last)) = (first, last) else { return Ok(ids.iter().map(|_| None).collect()) };
        let bytes = self.read_run(first, last.saturating_sub(first).saturating_add(1))?;
        Ok(ids.iter().map(|&id| self.page_in(&bytes, first, id)).collect())
    }

    /// The content of page `id` among `bytes`, the pages from `first`, as
    /// `read_ahead` takes it.
    fn page_in(&self, bytes: &[u8], first: u64, id: PageId) -> Option<Vec<u8>> {
        let at = usize::try_from(id.0.checked_sub(first)?).ok()?.checked_mul(self.page_size)?;
        let page = bytes.get(at..at.checked_add(self.page_size)?)?;
        self.check_in_use(id).ok()?;
        let body = self.unseal(id.0, page).ok()??;
        self.check_data(id, body).ok()?;
        let header = format::data_header(body)?;
        if !header.extents.is_empty() || header.directory != NONE {
            return None;
        }
        let mut stored = Vec::new();
        self.load(body, &mut stored).ok()?;
        self.known.set(id.0, &[]);
        add(&self.counters.reads, 1);
        if self.pipeline.plain(&header.ids) {
            return Some(stored);
        }
        self.pipeline.decode(id.0, &header.ids, &stored).ok().map(std::borrow::Cow::into_owned)
    }
}
