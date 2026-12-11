//! Unit tests of the built-in catalog store. Records read back as written,
//! the last whole one stands, the file is compacted into the other and a
//! crash during the switch leaves one standing (RULES.md R-TEST-1,
//! R-TEST-2).

use std::path::Path;

use super::*;
use crate::disk::block::HEADER_LEN;
use crate::disk::io::OpenMode;
use crate::disk::memory::MemoryFileSystem;
use crate::hash::crc::{CRC32_ISCSI, Crc};

fn hash() -> Arc<dyn HashFunction> {
    Arc::new(Crc::new(CRC32_ISCSI).unwrap())
}

/// Files checksummed with `hash`.
fn formats() -> FileFormats {
    FileFormats::of(hash())
}

fn disk() -> Arc<dyn FileSystem> {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    fs.create_dir_all(Path::new("/db")).unwrap();
    fs
}

const DIR: &str = "/db";

/// The store of `CatalogFiles` in `dir` of `fs`, if one is there.
fn opened(fs: &Arc<dyn FileSystem>, dir: &str) -> Option<Box<dyn CatalogStore>> {
    CatalogFiles.open(&StorePlace::new(fs, Path::new(dir), &formats())).unwrap()
}

/// Verifies: [DESIGN] RULES.md D25, the built-in catalog store. None is
/// where none was made, and one cannot be made where one is. A new one has
/// no record. Each record stands until the next. Opened again, it gives its
/// last.
#[test]
fn records_read_back_as_written() {
    let fs = disk();
    assert!(opened(&fs, DIR).is_none(), "none made yet");
    let store = CatalogFiles.create(&StorePlace::new(&fs, Path::new(DIR), &formats())).unwrap();
    assert!(CatalogFiles.create(&StorePlace::new(&fs, Path::new(DIR), &formats())).is_err(), "one is there");
    assert!(store.last().is_none());
    store.record(b"first", COMPACT_AFTER).unwrap();
    assert_eq!(store.last().as_deref(), Some(&b"first"[..]));
    store.record(b"second", COMPACT_AFTER).unwrap();
    drop(store);
    assert_eq!(opened(&fs, DIR).unwrap().last().as_deref(), Some(&b"second"[..]));
    assert_eq!(CatalogFiles.name(), "files");
}

/// Verifies: [DESIGN] RULES.md D25, compaction. After `COMPACT_AFTER`
/// records the next is written alone to the other file and the first
/// removed, so the catalog never grows past that. Opened again it gives the
/// last record. Then a crash during the switch is opened. With the new file
/// made but holding no record, the old stands. With both holding records,
/// the later stands. The other is removed.
#[test]
fn the_catalog_is_compacted_into_the_other_file() {
    let fs = disk();
    let dir = Path::new(DIR);
    let store = CatalogFile::create(Arc::clone(&fs), dir.to_path_buf(), (hash(), Pipeline::none())).unwrap();
    for n in 0..=COMPACT_AFTER {
        store.record(&n.to_le_bytes(), COMPACT_AFTER).unwrap();
    }
    assert!(fs.exists(&dir.join(name(1))).unwrap() && !fs.exists(&dir.join(name(0))).unwrap());
    let last = COMPACT_AFTER.to_le_bytes().to_vec();
    assert_eq!(store.last(), Some(last.clone()));
    drop(store);
    assert_eq!(opened(&fs, DIR).unwrap().last(), Some(last.clone()));
    // The switch began, with the other file made and no record in it yet.
    drop(BlockFile::create(&*fs, &dir.join(name(0)), hash(), Pipeline::none(), BlockOptions::default()).unwrap());
    assert_eq!(opened(&fs, DIR).unwrap().last(), Some(last));
    assert!(!fs.exists(&dir.join(name(0))).unwrap(), "the empty file is removed");
    // The switch wrote the new file, and the old is not yet removed.
    let newer = BlockFile::create(&*fs, &dir.join(name(0)), hash(), Pipeline::none(), BlockOptions::default()).unwrap();
    newer.append(&framed(u64::try_from(COMPACT_AFTER).unwrap() + 1, b"newer")).unwrap();
    drop(newer);
    assert_eq!(opened(&fs, DIR).unwrap().last().as_deref(), Some(&b"newer"[..]));
    assert!(!fs.exists(&dir.join(name(1))).unwrap(), "the older file is removed");
}

/// Verifies: [DESIGN] RULES.md D25, R-ERR-1. A record too short to hold its
/// sequence number is SQLCODE -916.
#[test]
fn a_record_without_its_sequence_is_corrupt() {
    assert_eq!(unframed(&[1, 2]).err().map(|e| e.code), Some(Code::Corrupt));
    assert_eq!(unframed(&framed(7, b"x")).unwrap(), (7, b"x".to_vec()));
}

/// What a call back got, so the last record and the outcome of the record
/// it asked for.
type CalledBack = (Option<Vec<u8>>, Option<Code>);

/// A file system in memory that, as it syncs a directory, asks the
/// catalog store it watches for its last record and to write another, as a
/// plug-in that called back would.
#[derive(Default)]
struct CallingBack {
    files: MemoryFileSystem,
    store: std::sync::OnceLock<std::sync::Weak<CatalogFile>>,
    /// What each call back got, so the last record and the outcome of the
    /// record asked for.
    got: Mutex<Vec<CalledBack>>,
}

impl FileSystem for CallingBack {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn crate::disk::io::DiskFile>> {
        self.files.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.files.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.files.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.files.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.files.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.files.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.files.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        if let Some(store) = self.store.get().and_then(std::sync::Weak::upgrade) {
            let again = store.record(b"again", 0).err().map(|e| e.code);
            lock_builtin(&self.got).push((store.last(), again));
        }
        self.files.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<crate::disk::io::FileLock> {
        self.files.lock(path)
    }
}

/// Verifies: [DESIGN] RULES.md R-ERR-4, D25. A record is written with no
/// lock held over the file system, which may be a plug-in. Called back as
/// it syncs the directory, the store gives its last record, the one
/// before, and refuses another record (SQLCODE -910) rather than wait for
/// itself. Regression test (R-TEST-7). The store's lock was held across the
/// file system's calls, and the call back waited for it for ever.
#[test]
fn a_record_is_written_with_no_lock_held() {
    let fs = Arc::new(CallingBack::default());
    fs.create_dir_all(Path::new(DIR)).unwrap();
    let files: Arc<dyn FileSystem> = fs.clone();
    let store = Arc::new(CatalogFile::create(files, Path::new(DIR).to_path_buf(), (hash(), Pipeline::none())).unwrap());
    store.record(b"first", COMPACT_AFTER).unwrap();
    fs.store.set(Arc::downgrade(&store)).unwrap();
    // Compacted at once, so the directory is synced as the file is made and
    // as the other is removed.
    store.record(b"second", 0).unwrap();
    let got = lock_builtin(&fs.got).clone();
    assert!(!got.is_empty(), "called back");
    assert!(got.iter().all(|g| *g == (Some(b"first".to_vec()), Some(Code::Api))), "{got:?}");
    assert_eq!(store.last().as_deref(), Some(&b"second"[..]));
}

/// A file system in memory whose directory syncs fail while `failing` is
/// set, so a new file of the store is not made.
#[derive(Default)]
struct FailingSync {
    files: MemoryFileSystem,
    failing: AtomicBool,
}

impl FileSystem for FailingSync {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn crate::disk::io::DiskFile>> {
        self.files.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.files.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.files.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.files.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.files.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.files.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.files.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        if self.failing.load(Ordering::Acquire) {
            return Err(SqlError::new(Code::Io, "[DESIGN] a test's directory sync fails"));
        }
        self.files.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<crate::disk::io::FileLock> {
        self.files.lock(path)
    }
}

/// An encoding that copies its input, so a pipeline of it differs from
/// none.
struct Copied;

impl crate::disk::encoding::Encoding for Copied {
    fn id(&self) -> crate::disk::encoding::EncodingId {
        crate::disk::encoding::EncodingId(77)
    }
    fn name(&self) -> &'static str {
        "copied"
    }
    fn overhead(&self, _: &str) -> usize {
        0
    }
    fn encode(&self, _: u64, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(input);
        Ok(())
    }
    fn decode(&self, _: u64, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(input);
        Ok(())
    }
}

/// Verifies: [DESIGN] RULES.md D25. A switch of formats asked for is
/// still asked for while the new file cannot be made, and is done by the
/// record after. A file compacted as it was full takes the new formats, so
/// the next record is not compacted again. Regression test (R-TEST-7). The
/// request was cleared before the new file was made, and a full file's
/// compaction left it standing.
#[test]
fn a_switch_of_formats_stands_until_its_file_is_made() {
    let fs = Arc::new(FailingSync::default());
    fs.create_dir_all(Path::new(DIR)).unwrap();
    let files: Arc<dyn FileSystem> = fs.clone();
    let store = CatalogFile::create(files, Path::new(DIR).to_path_buf(), (hash(), Pipeline::none())).unwrap();
    store.record(b"first", COMPACT_AFTER).unwrap();
    let copied: Arc<dyn crate::disk::encoding::Encoding> = Arc::new(Copied);
    store.set_formats(hash(), Pipeline::new(vec![copied]).unwrap());
    fs.failing.store(true, Ordering::Release);
    assert!(store.record(b"second", COMPACT_AFTER).is_err());
    assert_eq!(store.formats_behind(), 1, "still asked for");
    fs.failing.store(false, Ordering::Release);
    store.record(b"third", COMPACT_AFTER).unwrap();
    assert_eq!(store.formats_behind(), 0, "done");
    store.set_formats(hash(), Pipeline::none());
    store.record(b"fourth", 0).unwrap();
    assert_eq!(store.formats_behind(), 0, "the full file's compaction took the new formats");
}

// A switch killed at each of its steps (RULES.md D3630).
mod killed;

/// The bytes of the file at `path` of `fs`.
fn bytes_of(fs: &Arc<dyn FileSystem>, path: &Path) -> Vec<u8> {
    let file = fs.open(path, OpenMode::ReadOnly).unwrap();
    let mut bytes = vec![0; usize::try_from(file.size().unwrap()).unwrap()];
    file.read_exact_at(&mut bytes, 0).unwrap();
    bytes
}

/// Writes `bytes` as the whole file at `path` of `fs`, made anew.
fn write_whole(fs: &Arc<dyn FileSystem>, path: &Path, bytes: &[u8]) {
    if fs.exists(path).unwrap() {
        fs.remove(path).unwrap();
    }
    fs.open(path, OpenMode::CreateNew).unwrap().write_all_at(bytes, 0).unwrap();
}

/// The forms a crash may leave a new catalog file in before its header was
/// synced, each holding no record. It is empty, one byte, a header cut
/// short, a header's length of zeros, and a header that is zeros past its
/// first 64 bytes.
fn half_made_forms(fs: &Arc<dyn FileSystem>) -> Vec<Vec<u8>> {
    let scratch = Path::new(DIR).join("scratch");
    drop(BlockFile::create(&**fs, &scratch, hash(), Pipeline::none(), BlockOptions::default()).unwrap());
    let header = bytes_of(fs, &scratch);
    fs.remove(&scratch).unwrap();
    let len = usize::try_from(HEADER_LEN).unwrap();
    assert_eq!(header.len(), len);
    let mut torn = header.clone();
    torn[64..].fill(0);
    vec![Vec::new(), header[..1].to_vec(), header[..len.saturating_sub(1)].to_vec(), vec![0; len], torn]
}

/// Verifies: [DESIGN] RULES.md D3630, D25. A catalog whose other file a
/// switch left half made opens with its last record, whichever of the two
/// is the one in use. The half made file is removed, and the catalog takes
/// records again. The half made forms are empty, one byte, a header cut
/// short, a header's length of zeros and a header torn after its
/// first 64 bytes.
///
/// Regression test (R-TEST-7). With `catalog.0` empty beside a whole
/// `catalog.1`, the open was refused as SQLCODE -916, "too short to be a
/// block file", and the database never opened again.
#[test]
fn a_half_made_other_file_is_removed() {
    for active in 0..2 {
        let fs = disk();
        let dir = Path::new(DIR);
        let store = CatalogFile::create(Arc::clone(&fs), dir.to_path_buf(), (hash(), Pipeline::none())).unwrap();
        store.record(b"first", COMPACT_AFTER).unwrap();
        if active == 1 {
            store.record(b"second", 0).unwrap();
        }
        let last = store.last().unwrap();
        drop(store);
        for form in half_made_forms(&fs) {
            write_whole(&fs, &dir.join(name(1 - active)), &form);
            let reopened = opened(&fs, DIR).unwrap();
            assert_eq!(reopened.last(), Some(last.clone()), "active {active}, a half made file of {} bytes", form.len());
            assert!(!fs.exists(&dir.join(name(1 - active))).unwrap(), "the half made file is removed");
            reopened.record(&last, COMPACT_AFTER).unwrap();
        }
    }
}

/// Verifies: [DESIGN] RULES.md D4318, D3630, R-TEST-8. A catalog file half
/// made alone is removed, and there is no catalog, in a directory with no
/// data file, and in one with a data file that is marked made again. In
/// one with a data file and no mark it is refused, as SQLCODE -916, and
/// stays. MC/DC of the decision, no data file and the mark.
/// Regression test (R-TEST-7). A database killed as its first catalog file
/// was made was refused so at every start.
#[test]
fn a_half_made_catalog_file_alone_is_removed_where_none_was_ever_whole() {
    let dir = Path::new(DIR);
    let at = dir.join(name(0));
    for form in half_made_forms(&disk()) {
        for (data, marked, removed) in [(false, false, true), (true, true, true), (true, false, false)] {
            let fs = disk();
            write_whole(&fs, &at, &form);
            for (there, file) in [(data, DATA), (marked, REMADE)] {
                if there {
                    write_whole(&fs, &dir.join(file), b"");
                }
            }
            let found = CatalogFiles.open(&StorePlace::new(&fs, dir, &formats())).map(|found| found.is_some()).map_err(|e| e.code);
            assert_eq!(found, if removed { Ok(false) } else { Err(Code::Corrupt) }, "data {data}, marked {marked}");
            assert_eq!(fs.exists(&at).unwrap(), !removed);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D3630, D25. A catalog file not a block file
/// is still refused, as SQLCODE -916, unless it is half made beside a block
/// file. Alone beside a data file, an empty file and a header's length of
/// zeros are refused.
/// Beside a whole file, a file longer than a header that is not a block
/// file is refused, and so is a header of a hash function not given, as
/// SQLCODE -910. Nothing refused is removed.
#[test]
fn a_damaged_catalog_file_is_still_refused() {
    let refused = |fs: &Arc<dyn FileSystem>| CatalogFiles.open(&StorePlace::new(fs, Path::new(DIR), &formats())).err().map(|e| e.code);
    let dir = Path::new(DIR);
    let len = usize::try_from(HEADER_LEN).unwrap();
    for alone in [Vec::new(), vec![0; len]] {
        let fs = disk();
        write_whole(&fs, &dir.join(name(0)), &alone);
        write_whole(&fs, &dir.join(DATA), b"pages");
        assert_eq!(refused(&fs), Some(Code::Corrupt), "a half made file alone, of {} bytes", alone.len());
        assert!(fs.exists(&dir.join(name(0))).unwrap());
    }
    let fs = disk();
    let store = CatalogFile::create(Arc::clone(&fs), dir.to_path_buf(), (hash(), Pipeline::none())).unwrap();
    store.record(b"first", COMPACT_AFTER).unwrap();
    drop(store);
    let mut longer = bytes_of(&fs, &dir.join(name(0)));
    longer[0] ^= 1;
    write_whole(&fs, &dir.join(name(1)), &longer);
    assert_eq!(refused(&fs), Some(Code::Corrupt), "a damaged file longer than a header");
    let other: Arc<dyn HashFunction> = Arc::new(Crc::new(crate::hash::crc::CRC32_ISO_HDLC).unwrap());
    fs.remove(&dir.join(name(1))).unwrap();
    drop(BlockFile::create(&*fs, &dir.join(name(1)), other, Pipeline::none(), BlockOptions::default()).unwrap());
    assert_eq!(refused(&fs), Some(Code::Api), "a header of a hash function not given");
    assert!(fs.exists(&dir.join(name(0))).unwrap() && fs.exists(&dir.join(name(1))).unwrap(), "nothing removed");
}
