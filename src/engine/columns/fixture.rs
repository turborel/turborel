//! \[DESIGN\] The pages that the column store's unit tests write groups
//! on, written once for every module that tests them (R-TEST-10).

use std::borrow::Cow;
use std::sync::Arc;

use super::group::{Pages, Seal};
use crate::disk::buffer::{BufferPool, FileId};
use crate::engine::{MEMORY_POOL_BYTES, memory_file};
use crate::error::Result;
use crate::memory::MemoryBudget;
use crate::value::{DataType, Spelled};

/// An INTEGER column's type.
pub(crate) const INTEGER: DataType = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };

/// Pages stored as they are given.
pub(crate) struct Plain;

impl Seal for Plain {
    fn seal(&self, _: u64, content: &[u8]) -> Result<Vec<u8>> {
        Ok(content.to_vec())
    }
    fn open<'a>(&self, _: u64, stored: &'a [u8]) -> Result<Cow<'a, [u8]>> {
        Ok(Cow::Borrowed(stored))
    }
}

/// A file in memory to write a test's groups in.
pub(crate) fn file() -> (Arc<BufferPool>, FileId) {
    memory_file(&MemoryBudget::new(MEMORY_POOL_BYTES << 4_i32), "a test").unwrap()
}

/// The pages of `pool`'s `file`, each of `capacity` bytes. Chunks are
/// compressed and imprinted, by columns, not the hybrid layout. A test
/// that wants other pages changes these fields.
pub(crate) fn plain_pages(pool: &BufferPool, file: FileId, capacity: usize) -> Pages<'_, Plain> {
    Pages {
        pool,
        file,
        capacity,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: true,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    }
}
