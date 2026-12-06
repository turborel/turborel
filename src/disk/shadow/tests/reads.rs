//! Unit tests of reads of granules in side files. Granules next to each
//! other in a read whose blocks lie end to end are read with one read of
//! the side file, and the others each on their own, the bytes the same
//! either way (RULES.md D3842, R-TEST-1).

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::disk::block::{BlockFile, BlockId, BlockOptions};
use crate::disk::encoding::Pipeline;
use crate::disk::io::Durability;

/// A file system over `disk` that counts the reads of side files.
struct Counted {
    disk: Arc<dyn FileSystem>,
    reads: Arc<AtomicUsize>,
}

/// A file of a `Counted` file system, counting its reads in `reads` if it
/// is a side file.
struct CountedFile {
    file: Box<dyn DiskFile>,
    reads: Option<Arc<AtomicUsize>>,
}

impl DiskFile for CountedFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        if let Some(reads) = &self.reads {
            reads.fetch_add(1, Ordering::SeqCst);
        }
        self.file.read_at(buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.file.write_all_at(data, offset)
    }
    fn size(&self) -> Result<u64> {
        self.file.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.file.set_size(size)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.file.sync(durability)
    }
}

impl FileSystem for Counted {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let side = (0..2_usize).any(|which| side_path(Path::new(PATH), which) == path);
        Ok(Box::new(CountedFile { file: self.disk.open(path, mode)?, reads: side.then(|| Arc::clone(&self.reads)) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.disk.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.disk.exists(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.disk.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.disk.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.disk.remove_tree(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.disk.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.disk.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.disk.lock(path)
    }
}

/// Granule `number`'s content in these tests, a byte of its own.
fn granule(number: u8, round: u8) -> [u8; GRANULE] {
    [number.wrapping_mul(16).wrapping_add(round); GRANULE]
}

/// The side file reads a read of `len` bytes of `file` from `at` takes,
/// as `reads` counts them, and the bytes it read.
fn reads_of(file: &dyn DiskFile, reads: &AtomicUsize, (at, len): (u64, usize)) -> (usize, Vec<u8>) {
    let before = reads.load(Ordering::SeqCst);
    let mut back = vec![0_u8; len];
    file.read_exact_at(&mut back, at).unwrap();
    (reads.load(Ordering::SeqCst).wrapping_sub(before), back)
}

/// Verifies: [DESIGN] RULES.md D3842, D3490. A page written whole has its
/// granules' blocks end to end and is read with one read of the side file,
/// from its start or from within its first granule. Granules written apart
/// and out of order are read a run of blocks end to end at a time. A
/// granule held in memory between two in blocks splits their run, and so
/// does a granule of the sealed batch beside one written since. Every read
/// gives the newest bytes.
///
/// MC/DC of `placed`'s run test, the side file the same and the granule
/// next in the read. Granules 0 and 1 of the page are both (one read).
/// Granule 1 written since the seal is in the other side file (two reads).
/// Granule 1 held in memory leaves granule 2 not next in the run of
/// granule 0 (two reads). Of `read_payloads_at`'s test that a block
/// follows the last end to end, granules 0 and 1 written after 2 follow
/// (true), and granule 2's block, appended first, does not (false).
#[test]
fn granules_with_blocks_end_to_end_are_read_with_one_read() {
    {
        let reads = Arc::new(AtomicUsize::new(0));
        let counted: Arc<dyn FileSystem> = Arc::new(Counted { disk: disk(), reads: Arc::clone(&reads) });
        let shadows = ShadowFileSystem::new(Arc::clone(&counted), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(&[granule(0, 1), granule(1, 1)].concat(), 0).unwrap();
        let page = [granule(0, 1), granule(1, 1)].concat();
        assert_eq!(reads_of(&*file, &reads, (0, 2 * GRANULE)), (1, page.clone()), "a page, one read");
        let within = reads_of(&*file, &reads, (10, GRANULE + 100));
        assert_eq!(within, (1, page[10..GRANULE + 110].to_vec()), "from within its first granule");
        assert_eq!(reads_of(&*file, &reads, (5, 20)).0, 1, "within one granule");
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let counted: Arc<dyn FileSystem> = Arc::new(Counted { disk: disk(), reads: Arc::clone(&reads) });
    let shadows = ShadowFileSystem::new(Arc::clone(&counted), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    for number in [2_u8, 0, 1] {
        file.write_all_at(&granule(number, 1), side::offset(u64::from(number))).unwrap();
    }
    let three = [granule(0, 1), granule(1, 1), granule(2, 1)].concat();
    assert_eq!(reads_of(&*file, &reads, (0, 3 * GRANULE)), (2, three), "0 and 1 together, 2 alone");

    shadows.hold().unwrap();
    file.write_all_at(&granule(1, 2), side::offset(1)).unwrap();
    let held = [granule(0, 1), granule(1, 2), granule(2, 1)].concat();
    assert_eq!(reads_of(&*file, &reads, (0, 3 * GRANULE)), (2, held), "1 from memory, between");
    shadows.seal().unwrap();
    file.write_all_at(&granule(1, 3), side::offset(1)).unwrap();
    let sealed = [granule(0, 1), granule(1, 3)].concat();
    assert_eq!(reads_of(&*file, &reads, (0, 2 * GRANULE)), (2, sealed), "0 sealed, 1 written since");
    shadows.commit().unwrap();
    assert_eq!(content(&*counted), [granule(0, 1), granule(1, 3), granule(2, 1)].concat());
}

/// Verifies: [DESIGN] RULES.md D3842, D471. `read_payloads_at` fills its
/// buffer as reading each block's payload on its own would, past `skip`
/// bytes of each and `within` more of the first, for blocks end to end,
/// apart and out of order, and stops at the buffer's end. A `skip` and
/// `within` that leave nothing of the first payload are refused with
/// SQLCODE -910, and so is a read past the blocks appended.
#[test]
fn payloads_read_together_are_those_read_one_by_one() {
    let fs = disk();
    let blocks = BlockFile::create(&*fs, Path::new("/d/b"), hash(), Pipeline::none(), BlockOptions::default()).unwrap();
    let payloads: Vec<Vec<u8>> = (0..4_u8).map(|n| (0..40_u8).map(|i| n * 50 + i).collect()).collect();
    let ids = blocks.append_all(&payloads).unwrap();
    let one_by_one = |order: &[usize], (skip, within): (usize, usize), len: usize| {
        let mut out = Vec::new();
        for (n, &i) in order.iter().enumerate() {
            let from = if n == 0 { skip + within } else { skip };
            out.extend_from_slice(&payloads[i][from..]);
        }
        out.truncate(len);
        out
    };
    for order in [vec![0, 1, 2, 3], vec![2, 3, 0, 1], vec![3, 1], vec![1]] {
        let chosen: Vec<BlockId> = order.iter().map(|&i| ids[i]).collect();
        for (skip, within) in [(0, 0), (9, 0), (9, 5), (0, 39)] {
            let whole = one_by_one(&order, (skip, within), usize::MAX);
            for len in [whole.len(), whole.len() - 1, 1, 0] {
                let mut out = vec![0_u8; len];
                blocks.read_payloads_at(&chosen, 40, (skip, within), &mut out).unwrap();
                assert_eq!(out, one_by_one(&order, (skip, within), len), "{order:?} {skip} {within} {len}");
            }
        }
    }
    let mut out = [0_u8; 4];
    let refused = |skip, within, into: &mut [u8]| blocks.read_payloads_at(&ids, 40, (skip, within), into).err().map(|e| e.code);
    assert_eq!(refused(40, 0, &mut out), Some(Code::Api), "nothing past skip");
    assert_eq!(refused(30, 10, &mut out), Some(Code::Api), "nothing past within");
    let past = [BlockId(blocks.end().0)];
    assert_eq!(blocks.read_payloads_at(&past, 40, (0, 0), &mut out).err().map(|e| e.code), Some(Code::Api), "past the end");
}
