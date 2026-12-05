//! Unit tests of a flush's order (RULES.md R-TEST-1, D3703). A flush
//! writes each file's pages together, so a database past FILES.MAX_OPEN
//! opens each file it writes once, not once for each page.

use std::path::Path;
use std::sync::Arc;

use crate::disk::buffer::{BufferPool, Clock, FileId};
use crate::disk::encoding::Pipeline;
use crate::disk::io::Durability;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::{PageId, Pager};
use crate::files::{FileManager, Registry};
use crate::hash::HashFunction;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// The pages of each file made dirty.
const PAGES: u8 = 16;

/// The syncs of every file of `registry` so far. Each file closed past
/// the limit with writes not yet synced is synced first (RULES.md D56).
fn syncs(registry: &Registry) -> u64 {
    registry.infos().iter().map(|info| info.syncs).sum()
}

/// Verifies: [DESIGN] RULES.md D3703. Under a limit of one open file, a
/// flush of pages of two files made dirty in turn, one of each and again,
/// opens each file once. The file written first is closed once for the
/// other, and synced so, and the second is left open. Every page reads as
/// written after. Regression test (R-TEST-7). A flush wrote the pages in
/// the order they were made dirty, so it closed and synced one file for
/// the other at each page, and a server's stop with FILES.MAX_OPEN of 1
/// took minutes.
#[test]
fn a_flush_opens_each_file_once_past_the_limit() {
    let registry = Arc::new(Registry::default());
    registry.set_limit(1);
    let fs = FileManager::over(Arc::new(MemoryFileSystem::new()), Arc::clone(&registry));
    let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pool = BufferPool::new(64, Box::new(Clock::new(64))).unwrap();
    let files: Vec<FileId> = ["/a", "/b"]
        .iter()
        .map(|path| pool.add_pager(Arc::new(Pager::create(&fs, Path::new(path), Arc::clone(&hash), Pipeline::none(), 4096).unwrap())))
        .collect();
    let mut pages: Vec<(FileId, PageId, u8)> = Vec::new();
    for n in 0..PAGES {
        for &file in &files {
            let (id, mut held) = pool.new_page(file).unwrap();
            held.push(n);
            pages.push((file, id, n));
        }
    }
    for &file in &files {
        pool.sync(file, Durability::Data).unwrap();
    }
    for &(file, id, _) in &pages {
        pool.write(file, id).unwrap().push(1);
    }
    let before = syncs(&registry);
    pool.flush().unwrap();
    assert_eq!(syncs(&registry).saturating_sub(before), 1, "one file closed once for the other");
    for &(file, id, n) in &pages {
        let page = pool.read(file, id.0).unwrap();
        assert_eq!((page.first().copied(), page.get(1).copied()), (Some(n), Some(1)), "page {} of {file:?}", id.0);
    }
}
