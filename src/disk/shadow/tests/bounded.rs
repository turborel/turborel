//! Unit tests that a side file holds each granule once, whatever writes
//! cover it, so it is bounded by the size of the file it shadows (RULES.md
//! D30, D3490, R-TEST-1, R-TEST-7).

use super::*;
use crate::disk::block::{HEADER_LEN, framed_len};

/// A page's worth of granules, as the pager's default page.
const PAGE: usize = 2 * GRANULE;

/// The pages of the file the tests write.
const PAGES: usize = 64;

/// Half the pages of the file, the least size a cut leaves it.
const HALF: usize = 32;

/// The pages the pager zeroes in one write as it frees an extent.
const ZEROED: usize = 16;

/// Where page `page` starts.
fn at(page: usize) -> u64 {
    u64::try_from(page.checked_mul(PAGE).unwrap()).unwrap()
}

/// The most bytes a side file of a file of `size` bytes may take. That is
/// its header and a block for each granule, framed.
fn bound(size: usize) -> u64 {
    let block = framed_len(&*hash(), side::GRANULE_PAYLOAD);
    HEADER_LEN.checked_add(u64::try_from(size.div_ceil(GRANULE).checked_mul(block).unwrap()).unwrap()).unwrap()
}

/// The bytes side file `which` of the file at `PATH` takes on `disk`.
fn side_bytes(disk: &Arc<dyn FileSystem>, which: usize) -> u64 {
    disk.open(&side_path(Path::new(PATH), which), OpenMode::ReadOnly).unwrap().size().unwrap()
}

/// A file written through shadows and a copy of what it should hold.
struct Written {
    file: Box<dyn DiskFile>,
    model: Vec<u8>,
}

impl Written {
    /// Writes `data` at `offset`, to the file and the copy.
    fn write(&mut self, data: &[u8], offset: usize) {
        self.file.write_all_at(data, u64::try_from(offset).unwrap()).unwrap();
        let end = offset.checked_add(data.len()).unwrap();
        if self.model.len() < end {
            self.model.resize(end, 0);
        }
        self.model[offset..end].copy_from_slice(data);
    }

    /// Sets the size to `size`, of the file and the copy.
    fn set_size(&mut self, size: usize) {
        self.file.set_size(u64::try_from(size).unwrap()).unwrap();
        self.model.resize(size, 0);
    }

    /// Checks that the file reads as the copy.
    fn reads_as_written(&self) {
        let mut back = vec![1_u8; self.model.len()];
        self.file.read_exact_at(&mut back, 0).unwrap();
        assert!(back == self.model, "reads as written");
    }
}

/// Verifies: [DESIGN] RULES.md D30, D3490. Pages written as the pager
/// writes them, each alone, then zeroed many at once as an extent is
/// freed, then some written as one extent, then granules written in part,
/// then the file cut and grown again and its end written, round after
/// round with the runs falling at other places, leave a side file of no
/// more than a block for each granule of the file. Reads see the newest
/// throughout, and a commit copies it. This is a regression test. A write
/// whose granules lay in blocks of another run appended a block of its
/// own, and a cut forgot the blocks of the granules it cut, so the side
/// file held a page again for each such write, two and more times the file
/// in a load that took no checkpoint, until the disk was full.
#[test]
fn a_side_file_holds_each_granule_once_whatever_writes_cover_it() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    let mut written = Written { file, model: Vec::new() };
    for round in 0..6_usize {
        let byte = u8::try_from(round + 1).unwrap();
        for page in 0..PAGES {
            written.write(&[byte; PAGE], page * PAGE);
        }
        for first in (round % 3..PAGES - ZEROED).step_by(ZEROED) {
            written.write(&vec![0_u8; ZEROED * PAGE], first * PAGE);
        }
        written.write(&vec![byte.wrapping_add(100); 5 * PAGE], (round + 7) * PAGE);
        for page in (round..PAGES).step_by(5) {
            written.write(&[byte.wrapping_add(50); 100], page * PAGE + 3_000 + round);
        }
        written.set_size((HALF + round) * PAGE + 1_000);
        written.set_size(PAGES * PAGE);
        written.write(&vec![byte.wrapping_add(200); 3 * PAGE], (PAGES - 3) * PAGE);
        written.reads_as_written();
        assert!(side_bytes(&disk, 0) <= bound(PAGES * PAGE), "round {round}: {} bytes", side_bytes(&disk, 0));
    }
    assert_eq!(shadows.pending_bytes(), side_bytes(&disk, 0) - HEADER_LEN, "what is on disk is counted");
    shadows.commit().unwrap();
    assert!(content(&*disk) == written.model, "the commit copies the newest");
}

/// Verifies: [DESIGN] RULES.md D590, D1139, D3490. A checkpoint's captures
/// go over the blocks their granules have in the sealed batch's side file,
/// so capturing every page again and again leaves it no larger than a
/// block for each granule. Pages captured that the batch did not hold take
/// a block each. The commit copies the newest capture. This is a
/// regression test. A capture was appended each time, so a checkpoint's
/// side file grew by every page it captured, though the batch held it.
#[test]
fn captures_go_over_the_blocks_of_their_granules() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    file.write_all_at(&vec![9_u8; PAGES * PAGE], 0).unwrap();
    shadows.commit().unwrap();
    for page in 0..HALF {
        file.write_all_at(&[1_u8; PAGE], at(page)).unwrap();
    }
    shadows.seal_capturing().unwrap();
    let active = lock_builtin(&shadows.files).get(Path::new(PATH)).map(|s| read(&s.pending).unwrap().active.which).unwrap();
    let which = 1 - active;
    for round in 2_u8..6 {
        for page in 0..PAGES {
            file.write_captured_at(&[round; PAGE], at(page)).unwrap();
        }
        assert!(side_bytes(&disk, which) <= bound(PAGES * PAGE), "round {round}: {} bytes", side_bytes(&disk, which));
    }
    shadows.commit_sealed().unwrap();
    assert!(content(&*disk) == vec![5_u8; PAGES * PAGE], "the newest capture");
}
