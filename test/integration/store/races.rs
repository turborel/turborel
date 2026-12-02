//! A write of a store's file raced by a put of it (RULES.md D2720). The
//! store's write hooks hold a write between two of its steps while
//! another handle writes and syncs the file, so each race happens every
//! time. Then another process reads the file through a cache of one
//! chunk, as the store holds it.

use std::path::Path;

use turborel::disk::io::{DiskFile, Durability, FileSystem, OpenMode};
use turborel::disk::store::{CHUNK_BYTES, Pause, StoreFileSystem, pause_next_write};

use super::{CACHE, on_store, store_at};
use crate::common::Scratch;

/// The bytes of a page, as the tests write them.
const PAGE: usize = 8192;

/// The bytes at `offset` of `n` bytes of `file`.
fn bytes_at(file: &dyn DiskFile, offset: usize, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    file.read_exact_at(&mut out, u64::try_from(offset).unwrap()).unwrap();
    out
}

/// File `f` of `dir` as another process reads it through a cache of one
/// chunk, its size and the file opened.
fn reopened(
    store: &std::sync::Arc<dyn turborel::backup::BackupTarget>,
    dir: &Path,
) -> (StoreFileSystem, Box<dyn DiskFile>, turborel::disk::io::FileLock) {
    let fs = on_store(store, CHUNK_BYTES);
    let lock = fs.lock(&dir.join("lock")).unwrap();
    let f = fs.open(&dir.join("f"), OpenMode::ReadOnly).unwrap();
    (fs, f, lock)
}

/// Verifies: [DESIGN] RULES.md D2720. A writer fetches a chunk not held
/// unsynced to copy it. Before it holds its copy, another handle writes
/// another page of the chunk and syncs, so the chunk is put and named by
/// the synced tree. The first writer's copy is then of the bytes before
/// the other's page, so it fetches again and both pages are kept.
#[test]
fn a_chunk_put_while_a_writer_copies_it_keeps_both_writes() {
    let scratch = Scratch::new("store-race-copy");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&store, CACHE);
    fs.create_dir_all(&dir).unwrap();
    let lock = fs.lock(&dir.join("lock")).unwrap();
    let a = fs.open(&dir.join("f"), OpenMode::CreateNew).unwrap();
    a.write_all_at(&vec![1; CHUNK_BYTES], 0).unwrap();
    a.sync(Durability::Data).unwrap();
    let b = fs.open(&dir.join("f"), OpenMode::ReadWrite).unwrap();
    pause_next_write(
        Pause::Fetched,
        Box::new(move || {
            b.write_all_at(&[2; PAGE], u64::try_from(PAGE).unwrap()).unwrap();
            b.sync(Durability::Data).unwrap();
        }),
    );
    a.write_all_at(&[3; PAGE], 0).unwrap();
    a.sync(Durability::Data).unwrap();
    assert_eq!(fs.unsynced_bytes().unwrap(), (0, 0));
    assert_eq!(bytes_at(&*a, PAGE, PAGE), vec![2; PAGE], "the other writer's page, here");
    drop((a, lock));
    let (_fs, f, _lock) = reopened(&store, &dir);
    assert_eq!(bytes_at(&*f, 0, PAGE), vec![3; PAGE]);
    assert_eq!(bytes_at(&*f, PAGE, PAGE), vec![2; PAGE], "the other writer's page, in the store");
    assert_eq!(bytes_at(&*f, 2 * PAGE, PAGE), vec![1; PAGE]);
}

/// Verifies: [DESIGN] RULES.md D2720. A write that grows a file is put by
/// another handle's sync just after it is written. Once within a chunk
/// held unsynced, and once into a chunk of its own past the file's end.
/// The sync puts each chunk up to the size the write gave the file, so
/// both writes are kept, here and in the store.
#[test]
fn a_write_that_grows_a_file_is_put_with_its_size() {
    let scratch = Scratch::new("store-race-size");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&store, CACHE);
    fs.create_dir_all(&dir).unwrap();
    let lock = fs.lock(&dir.join("lock")).unwrap();
    let a = fs.open(&dir.join("f"), OpenMode::CreateNew).unwrap();
    a.write_all_at(&[1; PAGE], 0).unwrap();
    for (offset, value) in [(PAGE, 2_u8), (CHUNK_BYTES, 3)] {
        let b = fs.open(&dir.join("f"), OpenMode::ReadWrite).unwrap();
        pause_next_write(Pause::Written, Box::new(move || b.sync(Durability::Data).unwrap()));
        a.write_all_at(&[value; PAGE], u64::try_from(offset).unwrap()).unwrap();
    }
    a.sync(Durability::Data).unwrap();
    assert_eq!(fs.unsynced_bytes().unwrap(), (0, 0));
    let end = CHUNK_BYTES + PAGE;
    assert_eq!(a.size().unwrap(), u64::try_from(end).unwrap());
    assert_eq!(bytes_at(&*a, CHUNK_BYTES, PAGE), vec![3; PAGE], "the chunk past the end, here");
    drop((a, lock));
    let (_fs, f, _lock) = reopened(&store, &dir);
    assert_eq!(f.size().unwrap(), u64::try_from(end).unwrap());
    assert_eq!(bytes_at(&*f, 0, PAGE), vec![1; PAGE]);
    assert_eq!(bytes_at(&*f, PAGE, PAGE), vec![2; PAGE], "the page within the chunk, in the store");
    assert_eq!(bytes_at(&*f, CHUNK_BYTES, PAGE), vec![3; PAGE], "the chunk past the end, in the store");
}

/// Verifies: [DESIGN] RULES.md D1535, D2720. A chunk a write makes unsynced
/// is counted against the cache's bound as it is made. Another handle's
/// sync puts the chunk before the write returns, and the bytes that put
/// cleans were counted already. So once all is synced the count is none,
/// and read again the cache holds no more than its bound of one chunk.
#[test]
fn a_chunk_put_before_its_write_returns_is_counted_once() {
    let scratch = Scratch::new("store-race-count");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&store, CHUNK_BYTES);
    fs.create_dir_all(&dir).unwrap();
    let _lock = fs.lock(&dir.join("lock")).unwrap();
    let a = fs.open(&dir.join("f"), OpenMode::CreateNew).unwrap();
    let b = fs.open(&dir.join("f"), OpenMode::ReadWrite).unwrap();
    pause_next_write(Pause::Written, Box::new(move || b.sync(Durability::Data).unwrap()));
    a.write_all_at(&[1; PAGE], 0).unwrap();
    a.sync(Durability::Data).unwrap();
    assert_eq!(fs.unsynced_bytes().unwrap(), (0, 0), "the count of unsynced bytes drifted");
    assert_eq!(bytes_at(&*a, 0, PAGE), vec![1; PAGE]);
    assert!(fs.cached_bytes() <= fs.cache_limit(), "{} cached of {}", fs.cached_bytes(), fs.cache_limit());
}
