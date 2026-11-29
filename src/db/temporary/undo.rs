//! \[DESIGN\] Where an instance of a temporary table keeps the older versions
//! its transactions keep (RULES.md D49). They go to a log whose records are
//! pages of the instance's own scratch file (`db/temporary/pages.rs`). So they
//! share its pool of MEMORY.WORK_BYTES, reserved of the budget. They go to the
//! file as the pool evicts them, through the encodings spill files take
//! (RULES.md D48). They are removed with the file, and are never logged or
//! recovered. The undo store over the log (`engine/rows/undo.rs`) gathers
//! versions in batches of a page's content, so a record is mostly one page.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::error::{Code, Result, SqlError};
use crate::log::marks::{ByteMarks, place};
use crate::log::{Log, LogCapabilities, Lsn, Records};
use crate::sync::lock_builtin;

/// \[DESIGN\] A log in pages of a scratch file. Each record is a page of
/// its own, with overflow pages if it is longer than one holds, and is
/// found by its position. Positions are 1, 2, 3 and so on, as `MemoryLog`'s
/// are. It is not durable, and lasts as long as its file.
pub(super) struct PagedLog {
    pool: Arc<BufferPool>,
    file: FileId,
    state: Mutex<State>,
}

/// The pages of a log's records still kept, by position, and the last
/// position given.
#[derive(Default)]
struct State {
    pages: BTreeMap<Lsn, PageId>,
    last: u64,
    /// The bytes of the records kept (RULES.md D1231).
    marks: ByteMarks,
}

impl PagedLog {
    /// An empty log in pager file `file` of `pool`.
    pub(super) fn new(pool: Arc<BufferPool>, file: FileId) -> PagedLog {
        PagedLog { pool, file, state: Mutex::default() }
    }

    /// The content of page `page`.
    fn content(&self, page: PageId) -> Result<Vec<u8>> {
        Ok(self.pool.read(self.file, page.0)?.to_vec())
    }
}

impl Log for PagedLog {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: false }
    }

    /// Writes the page under the state's lock, so positions follow the
    /// order of appends.
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let mut state = lock_builtin(&self.state);
        let last = state.last.checked_add(1).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] the log has no position left"))?;
        let (page, mut content) = self.pool.new_page(self.file)?;
        *content = record.to_vec();
        drop(content);
        state.last = last;
        state.pages.insert(Lsn(last), page);
        state.marks.push(record.len());
        Ok(Lsn(last))
    }

    fn sync(&self, through: Lsn) -> Result<()> {
        if through.0 > lock_builtin(&self.state).last {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] the log has no position {} yet", through.0)));
        }
        Ok(())
    }

    /// Takes the pages as it is called, and reads each as its record is.
    fn read_from(&self, from: Lsn) -> Records<'_> {
        let pages: Vec<(Lsn, PageId)> = lock_builtin(&self.state).pages.range(from..).map(|(&at, &page)| (at, page)).collect();
        Box::new(pages.into_iter().map(move |(at, page)| Ok((at, self.content(page)?))))
    }

    fn read_at(&self, at: Lsn) -> Result<Option<Vec<u8>>> {
        let page = lock_builtin(&self.state).pages.get(&at).copied();
        page.map(|p| self.content(p)).transpose()
    }

    /// Frees each page in the file. One that cannot be freed stays for a
    /// later call.
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        let mut state = lock_builtin(&self.state);
        while let Some((&at, &page)) = state.pages.first_key_value().filter(|(at, _)| **at < before) {
            self.pool.free(self.file, page)?;
            state.pages.remove(&at);
            state.marks.drain_front(1);
        }
        Ok(())
    }

    fn end(&self) -> Lsn {
        Lsn(lock_builtin(&self.state).last.saturating_add(1))
    }

    /// Positions are consecutive from the first kept.
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        let state = lock_builtin(&self.state);
        let first = state.pages.first_key_value().map_or(state.last.saturating_add(1), |(at, _)| at.0);
        state.marks.between(place(first, from.0), place(first, to.0))
    }
}

#[cfg(test)]
mod tests;
