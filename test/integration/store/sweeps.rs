//! A read or write of a store's file raced by a sweep (RULES.md D2721).
//! The store's hooks hold the read or write once it took the place of a
//! chunk's bytes, while another handle writes the chunk and syncs and a
//! checkpoint sweeps what no manifest names, so the race happens every
//! time. The cache holds one chunk, so the place is fetched from the
//! store.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::store::{CHUNK_BYTES, Checkpointed, Pause, StoreFileSystem, pause_next_write};

use turborel::backup::BackupTarget;

use super::{objects_of, on_store, store_at};
use crate::common::Scratch;

/// The bytes of a page, as the tests write them.
const PAGE: usize = 8192;

/// The bytes at `offset` of `n` bytes of `file`.
fn bytes_at(file: &dyn DiskFile, offset: usize, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    file.read_exact_at(&mut out, u64::try_from(offset).unwrap()).unwrap();
    out
}

/// Holds this thread's next read or write of a store's file once it took
/// a chunk's place, while handle `other` of file `f` writes its first page
/// as twos and syncs, and a checkpoint of `dir` sweeps the objects no
/// manifest names, the place taken among them.
fn swept_meanwhile(fs: &StoreFileSystem, dir: &Path, other: Box<dyn DiskFile>) {
    let fs = fs.clone();
    let dir = dir.to_path_buf();
    pause_next_write(
        Pause::Taken,
        Box::new(move || {
            other.write_all_at(&[2; PAGE], 0).unwrap();
            other.sync(Durability::Data).unwrap();
            let checkpoint = Checkpointed {
                through: 1,
                start: 1,
                streams: Vec::new(),
                wall: 0,
                highest_id: 0,
                highest_timestamp: 0,
                image: Vec::new(),
                retain: 0,
                now: 0,
            };
            fs.versions().unwrap().checkpointed(&dir, &checkpoint).unwrap();
        }),
    );
}

/// A file `f` of a database's directory on a file system whose cache
/// holds one chunk, its first chunk ones and synced, with two handles.
struct Synced {
    store: Arc<dyn BackupTarget>,
    fs: StoreFileSystem,
    dir: PathBuf,
    _lock: FileLock,
    a: Box<dyn DiskFile>,
    b: Box<dyn DiskFile>,
}

/// `Synced`, in `scratch`.
fn synced_file(scratch: &Scratch) -> Synced {
    let store = store_at(scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&store, CHUNK_BYTES);
    fs.create_dir_all(&dir).unwrap();
    let lock = fs.lock(&dir.join("lock")).unwrap();
    let a = fs.open(&dir.join("f"), OpenMode::CreateNew).unwrap();
    a.write_all_at(&vec![1; CHUNK_BYTES], 0).unwrap();
    a.sync(Durability::Data).unwrap();
    let b = fs.open(&dir.join("f"), OpenMode::ReadWrite).unwrap();
    Synced { store, fs, dir, _lock: lock, a, b }
}

/// Verifies: [DESIGN] RULES.md D2721. A read takes the place of a chunk's
/// bytes, a leaf of the synced tree. Before it fetches the leaf, another
/// handle writes the chunk and syncs, and a checkpoint sweeps the leaf and
/// chunk no manifest names any more. The read finds them gone where the
/// chunk has moved, so it reads again where it is now, and gets the other
/// handle's page, never an error.
#[test]
fn a_read_of_a_chunk_swept_meanwhile_reads_where_it_is_now() {
    let scratch = Scratch::new("store-sweep-read");
    let Synced { fs, dir, _lock, a, b, .. } = synced_file(&scratch);
    swept_meanwhile(&fs, &dir, b);
    let read = bytes_at(&*a, 0, 2 * PAGE);
    assert_eq!(read.get(..PAGE), Some(&[2; PAGE][..]), "the page the other handle wrote");
    assert_eq!(read.get(PAGE..), Some(&[1; PAGE][..]));
}

/// Verifies: [DESIGN] RULES.md D2721. A write that copies a chunk takes
/// the place of its bytes, and before it fetches them the chunk is
/// written by another handle, synced and the old place swept. The write
/// fetches again where the chunk is now, so both pages are kept.
#[test]
fn a_write_of_a_chunk_swept_meanwhile_copies_it_where_it_is_now() {
    let scratch = Scratch::new("store-sweep-write");
    let Synced { fs, dir, _lock, a, b, .. } = synced_file(&scratch);
    swept_meanwhile(&fs, &dir, b);
    a.write_all_at(&[3; PAGE], u64::try_from(PAGE).unwrap()).unwrap();
    a.sync(Durability::Data).unwrap();
    assert_eq!(bytes_at(&*a, 0, PAGE), vec![2; PAGE], "the page the other handle wrote");
    assert_eq!(bytes_at(&*a, PAGE, PAGE), vec![3; PAGE]);
    assert_eq!(fs.unsynced_bytes().unwrap(), (0, 0));
}

/// The names of the objects of the space of `dir` in `store`.
fn names_of(store: &dyn BackupTarget, dir: &Path) -> BTreeSet<String> {
    objects_of(store, dir).into_iter().map(|(name, _)| name).collect()
}

/// Verifies: [DESIGN] RULES.md D1630, D2721. A read takes a chunk's place,
/// and before it fetches it the chunk is written, synced and swept, and
/// then written and synced again, so new objects of the same file and
/// place are put. No name the sweep took is ever put again, as a version
/// is never given twice, so the read finds its place gone, never other
/// bytes under it, and reads the chunk where it is now.
#[test]
fn a_swept_place_is_never_put_again_before_a_read_fetches_it() {
    let scratch = Scratch::new("store-sweep-reuse");
    let Synced { store, fs, dir, _lock, a, b } = synced_file(&scratch);
    let before = names_of(&*store, &dir);
    let swept = Arc::new(Mutex::new(BTreeSet::new()));
    let (inner, seen, at) = (fs.clone(), Arc::clone(&swept), dir.clone());
    let objects = Arc::clone(&store);
    pause_next_write(
        Pause::Taken,
        Box::new(move || {
            b.write_all_at(&[2; PAGE], 0).unwrap();
            b.sync(Durability::Data).unwrap();
            let checkpoint = Checkpointed {
                through: 1,
                start: 1,
                streams: Vec::new(),
                wall: 0,
                highest_id: 0,
                highest_timestamp: 0,
                image: Vec::new(),
                retain: 0,
                now: 0,
            };
            inner.versions().unwrap().checkpointed(&at, &checkpoint).unwrap();
            let left = names_of(&*objects, &at);
            seen.lock().unwrap().extend(before.difference(&left).cloned());
            b.write_all_at(&[4; PAGE], 0).unwrap();
            b.sync(Durability::Data).unwrap();
        }),
    );
    let read = bytes_at(&*a, 0, 2 * PAGE);
    assert_eq!(read.get(..PAGE), Some(&[4; PAGE][..]), "the row as the last sync left it");
    assert_eq!(read.get(PAGE..), Some(&[1; PAGE][..]));
    let swept = swept.lock().unwrap();
    assert!(!swept.is_empty(), "the sweep took the place the read held");
    let now = names_of(&*store, &dir);
    assert!(swept.is_disjoint(&now), "a name swept was put again: {:?}", swept.intersection(&now).collect::<Vec<_>>());
}
