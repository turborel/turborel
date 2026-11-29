//! \[DESIGN\] Where an instance of a temporary table keeps its pages
//! (RULES.md D49). Its rows, its index entries and the older versions its
//! transactions keep (`db/temporary/undo.rs`) share one scratch file of the
//! database's temporary files (`ScratchFile`), as a spill area does (D38).
//! The file has a buffer pool of the session's MEMORY.WORK_BYTES, reserved
//! of the memory budget. What the pool does not hold goes to the file
//! through the encodings spill files take, so it is encrypted when the
//! database encrypts anything (D48). The file is made when first needed and
//! removed once the instance is emptied or gone. A crash leaves it among
//! the temporary files the database clears as it opens.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::disk::buffer::{BufferPool, FileId};
use crate::error::Result;
use crate::memory::MemoryBudget;
use crate::spill::WorkAreas;
use crate::spill::paged::ScratchFile;
use crate::sync::lock_builtin;

/// \[DESIGN\] What an instance's pages are made of. Their pool is reserved
/// of `budget`. The temporary files of `work` hold their file and its
/// spills. `bytes` sizes their pool until it is resized.
#[derive(Clone)]
pub(crate) struct Place {
    pub(crate) budget: Arc<MemoryBudget>,
    pub(crate) work: Arc<WorkAreas>,
    pub(crate) bytes: usize,
    /// The rankings a full-text index of it may name (RULES.md D87).
    pub(crate) rankings: crate::fulltext::rank::Rankings,
}

/// \[DESIGN\] An instance's pages. There are none until first needed. Then
/// they are a scratch file in a pool of its own, of the bytes last given,
/// named for the table `what`.
pub(super) struct Pages {
    pub(super) place: Place,
    bytes: AtomicUsize,
    what: String,
    made: Mutex<Option<Arc<ScratchFile>>>,
}

impl Pages {
    /// None yet, to be made at `place`, for the instance of table `what`.
    pub(super) fn new(place: &Place, what: &str) -> Pages {
        let what = format!("the pages of temporary table {what}");
        Pages { place: place.clone(), bytes: AtomicUsize::new(place.bytes), what, made: Mutex::default() }
    }

    /// Sizes their pool to `bytes`, if it is made after this. The size is
    /// the session's MEMORY.WORK_BYTES as its statement begins.
    pub(super) fn resize(&self, bytes: usize) {
        self.bytes.store(bytes, Ordering::Release);
    }

    /// The pool and file, made if they are not.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant the pool; SQLCODE -915 if
    /// the file cannot be made.
    pub(super) fn file(&self) -> Result<(Arc<BufferPool>, FileId)> {
        let mut made = lock_builtin(&self.made);
        if let Some(file) = made.as_ref() {
            return Ok((Arc::clone(file.pool()?), file.id()));
        }
        let temp = self.place.work.scratch();
        let file = Arc::new(ScratchFile::create(&self.place.budget, &temp, self.bytes.load(Ordering::Acquire), &self.what)?);
        let pool = Arc::clone(file.pool()?);
        let id = file.id();
        *made = Some(file);
        Ok((pool, id))
    }

    /// Removes the file, so there are no pages again. Nothing reads it once
    /// the rows and entries made in it are dropped.
    pub(super) fn emptied(&self) {
        *lock_builtin(&self.made) = None;
    }
}
