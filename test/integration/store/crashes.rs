//! A crash in the middle of each step of a database on a store: a commit
//! and checkpoint, a copy's making, its first opening, and its dropping
//! (RULES.md D1531, D1533, D1539, D1541, D1544). The fault store dies at
//! each change in turn, the process with it, and another opens the store.

use std::path::Path;
use std::sync::Arc;

use turborel::backup::BackupTarget;
use turborel::backup::seed::RecoveryTarget;
use turborel::db::backup::CopyOptions;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{Durability, FileSystem, OpenMode};
use turborel::disk::store::CHUNK_BYTES;

use super::faults::FaultStore;
use super::{CACHE, base, fs_of, objects_of, on_store, opened, state, store_at};
use crate::common::Scratch;

/// The most changes a step of these makes, past which a test fails.
const MOST: u64 = 400;

/// The bytes of a page, as a file is grown here.
const PAGE: usize = 8192;

/// The database in `dir` of `store`, opened by a process that dies at the
/// change after the next `n` it makes from now, or the error it opened with.
fn dying(store: &Arc<FaultStore>, dir: &Path, n: u64) -> turborel::error::Result<Database> {
    let fs: Arc<dyn FileSystem> = fs_of(&(Arc::clone(store) as Arc<dyn BackupTarget>));
    store.die_after(n);
    let db = Database::new();
    db.register_engine(Box::new(crate::database::LockingEngine)).unwrap();
    db.open_files(&fs, dir, &OpenOptions::default())?;
    Ok(db)
}

/// Verifies: [DESIGN] RULES.md D1531, D1533. A process that dies at any
/// change of a commit and the checkpoint after leaves the store whole:
/// another opens it, and it holds every commit acknowledged before, and the
/// one under way only if it was acknowledged.
#[test]
fn a_crash_at_each_change_of_a_commit_and_checkpoint() {
    let scratch = Scratch::new("crash-commit");
    let inner = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let db = opened(&fs_of(&inner), &dir);
    base(&db, 200);
    db.close().unwrap();
    drop(db);
    let mut expected = state(&opened(&fs_of(&inner), &dir));
    for n in 0..MOST {
        let faulty = FaultStore::new(Arc::clone(&inner));
        faulty.die_after(u64::MAX);
        let db = opened(&fs_of(&(Arc::clone(&faulty) as Arc<dyn BackupTarget>)), &dir);
        faulty.die_after(n);
        let s = db.session("APP");
        s.run(&format!("INSERT INTO T VALUES ({}, 1, 'n')", 1_000 + n)).unwrap();
        let would = crate::database::rows(&s, "SELECT COUNT(*), SUM(V), MAX(K) FROM T").unwrap();
        let committed = s.commit().is_ok();
        let checkpointed = committed && db.checkpoint().is_ok();
        let done = checkpointed && !faulty.died();
        drop((s, db));
        let again = opened(&fs_of(&inner), &dir);
        let found = state(&again);
        // A commit that failed may have been made durable before it failed,
        // as its outcome is then not known; one acknowledged always was.
        assert!(found == would || (!committed && found == expected), "died at change {n}: {found:?}");
        expected = found;
        again.close().unwrap();
        if done {
            return;
        }
    }
    panic!("the commit and checkpoint made more than {MOST} changes");
}

/// File `f` of `dir` in `store`, whole, as a process reads it through a
/// cache of one chunk.
fn file_in(store: &Arc<dyn BackupTarget>, dir: &Path) -> Vec<u8> {
    let fs = on_store(store, CHUNK_BYTES);
    let _lock = fs.lock(&dir.join("lock")).unwrap();
    let f = fs.open(&dir.join("f"), OpenMode::ReadOnly).unwrap();
    let mut out = vec![0; usize::try_from(f.size().unwrap()).unwrap()];
    f.read_exact_at(&mut out, 0).unwrap();
    out
}

/// Verifies: [DESIGN] RULES.md D1533, D2720. A file grows through a cache
/// of one chunk, so its chunks are put as they are written, and is then
/// synced. A process that dies at any change of that leaves the file as
/// its last sync left it or as the sync under way made it, its size and
/// its pages together, never a size whose pages are short of it. The
/// cache's count of unsynced bytes stays that of the chunks the file
/// holds, whatever put failed.
#[test]
fn a_crash_at_each_change_of_a_file_grown_past_the_cache() {
    let scratch = Scratch::new("crash-grown");
    let inner = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&inner, CACHE);
    fs.create_dir_all(&dir).unwrap();
    let lock = fs.lock(&dir.join("lock")).unwrap();
    let f = fs.open(&dir.join("f"), OpenMode::CreateNew).unwrap();
    f.write_all_at(&vec![1; 2 * CHUNK_BYTES + 3 * PAGE], 0).unwrap();
    f.sync(Durability::Data).unwrap();
    drop((f, lock, fs));
    let grown = vec![2_u8; 5 * CHUNK_BYTES];
    let mut expected = file_in(&inner, &dir);
    for n in 0..MOST {
        let faulty = FaultStore::new(Arc::clone(&inner));
        faulty.die_after(u64::MAX);
        let fs = on_store(&(Arc::clone(&faulty) as Arc<dyn BackupTarget>), CHUNK_BYTES);
        let lock = fs.lock(&dir.join("lock")).unwrap();
        let f = fs.open(&dir.join("f"), OpenMode::ReadWrite).unwrap();
        faulty.die_after(n);
        let written = grown.chunks(PAGE).zip((0_u64..).step_by(PAGE)).try_for_each(|(page, at)| f.write_all_at(page, at));
        let done = written.is_ok() && f.sync(Durability::Data).is_ok() && !faulty.died();
        let (counted, held) = fs.unsynced_bytes().unwrap();
        assert_eq!(counted, held, "died at change {n}: the count of unsynced bytes drifted");
        drop((f, lock, fs));
        let found = file_in(&inner, &dir);
        assert!(found == expected || found == grown, "died at change {n}: {} bytes", found.len());
        expected = found;
        if done {
            return;
        }
    }
    panic!("growing the file made more than {MOST} changes");
}

/// The parent in `scratch`, closed, and what it holds.
fn parent(scratch: &Scratch, store: &Arc<dyn BackupTarget>) -> Vec<String> {
    let db = opened(&fs_of(store), &scratch.path("db"));
    base(&db, 300);
    let held = state(&db);
    db.close().unwrap();
    held
}

/// Verifies: [EXTENSION] RULES.md D1539, D1541. A process that dies at any
/// change of a copy's making leaves the parent whole, and either the copy
/// whole, which opens to the parent's state, or none: DROP DATABASE COPY
/// then removes what was put, the same copy is made again after, and no
/// object of it is left once dropped.
#[test]
fn a_crash_at_each_change_of_a_copy_s_making() {
    let scratch = Scratch::new("crash-copy");
    let inner = store_at(&scratch, "store");
    let expected = parent(&scratch, &inner);
    let dir = scratch.path("db");
    for n in 0..MOST {
        let copy = scratch.path(&format!("copy{n}"));
        let faulty = FaultStore::new(Arc::clone(&inner));
        let db = dying(&faulty, &dir, u64::MAX).unwrap();
        faulty.die_after(n);
        let made = db.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).is_ok();
        let done = made && !faulty.died();
        drop(db);
        let db = opened(&fs_of(&inner), &dir);
        assert_eq!(state(&db), expected, "the parent, dead at change {n}");
        let whole = !inner.list(&format!("{}/-m/", turborel::disk::store::space_name(&copy))).unwrap().is_empty();
        if whole {
            assert_eq!(state(&opened(&fs_of(&inner), &copy)), expected, "the copy, dead at change {n}");
        }
        let _ = db.drop_copy(&copy);
        assert!(objects_of(&*inner, &copy).is_empty(), "nothing left of copy {n}");
        db.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
        assert_eq!(state(&opened(&fs_of(&inner), &copy)), expected, "made again after change {n}");
        db.drop_copy(&copy).unwrap();
        db.close().unwrap();
        if done {
            return;
        }
    }
    panic!("a copy's making made more than {MOST} changes");
}

/// Verifies: [EXTENSION] RULES.md D1539. A process that dies at any change
/// of a copy's first opening leaves it to be opened again, from the start,
/// by another, and it then holds the parent's state.
#[test]
fn a_crash_at_each_change_of_a_copy_s_first_opening() {
    let scratch = Scratch::new("crash-settle");
    let inner = store_at(&scratch, "store");
    let expected = parent(&scratch, &inner);
    let copy = scratch.path("copy");
    let db = opened(&fs_of(&inner), &scratch.path("db"));
    db.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
    db.close().unwrap();
    for n in 0..MOST {
        let faulty = FaultStore::new(Arc::clone(&inner));
        let first = dying(&faulty, &copy, n);
        let done = first.as_ref().is_ok_and(|_| !faulty.died());
        drop(first);
        let again = opened(&fs_of(&inner), &copy);
        assert_eq!(state(&again), expected, "dead at change {n}");
        if done {
            return;
        }
        again.close().unwrap();
        drop(again);
        let fresh = opened(&fs_of(&inner), &scratch.path("db"));
        fresh.drop_copy(&copy).unwrap();
        fresh.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
        fresh.close().unwrap();
    }
    panic!("a copy's first opening made more than {MOST} changes");
}

/// Verifies: [EXTENSION] RULES.md D1541. A process that dies at any change
/// of a copy's dropping leaves the copy for a dropping run again, which
/// finishes it: no object of the copy is left, and the parent holds what
/// it held, its view showing no copy.
#[test]
fn a_crash_at_each_change_of_a_copy_s_dropping() {
    let scratch = Scratch::new("crash-drop");
    let inner = store_at(&scratch, "store");
    let expected = parent(&scratch, &inner);
    let (dir, copy) = (scratch.path("db"), scratch.path("copy"));
    for n in 0..MOST {
        let db = opened(&fs_of(&inner), &dir);
        db.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
        drop(opened(&fs_of(&inner), &copy));
        db.close().unwrap();
        drop(db);
        let faulty = FaultStore::new(Arc::clone(&inner));
        let db = dying(&faulty, &dir, u64::MAX).unwrap();
        faulty.die_after(n);
        let dropped = db.drop_copy(&copy).is_ok();
        let done = dropped && !faulty.died();
        drop(db);
        let db = opened(&fs_of(&inner), &dir);
        if !done {
            db.drop_copy(&copy).unwrap();
        }
        assert!(objects_of(&*inner, &copy).is_empty(), "dead at change {n}");
        assert_eq!(db.copies().unwrap().len(), 0);
        assert_eq!(state(&db), expected);
        db.close().unwrap();
        if done {
            return;
        }
    }
    panic!("a copy's dropping made more than {MOST} changes");
}
