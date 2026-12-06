//! Unit tests of batches prepared for a checkpoint, the file's after a
//! crash only if the checkpoint's image was recorded (RULES.md D4040,
//! R-TEST-1, R-TEST-2, R-TEST-7).

use super::*;

/// The checkpoint the batch is prepared for, by its position.
const AT: u64 = 40;

/// A file committed holding ones, then twos written, its batch sealed and
/// prepared for the checkpoint at `AT`, and its file system dropped as a
/// crash leaves it. A second file is removed in the same batch. Then the
/// files as a shadowing told `decided` opens them, the content of the
/// first and whether the second is there.
fn crashed_prepared(decided: Option<u64>) -> (Vec<u8>, bool) {
    let disk = disk();
    {
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(&[1_u8; 5_000], 0).unwrap();
        drop(shadows.open(Path::new(OTHER), OpenMode::CreateNew).unwrap());
        shadows.commit().unwrap();
        file.write_all_at(&[2_u8; 100], 4_000).unwrap();
        file.set_size(6_000).unwrap();
        shadows.remove(Path::new(OTHER)).unwrap();
        shadows.seal().unwrap();
        shadows.sealed_for(AT);
        shadows.prepare_sealed(AT).unwrap();
    }
    let again = ShadowFileSystem::new(Arc::clone(&disk), hash());
    if let Some(through) = decided {
        again.decide(through);
    }
    drop(again.open(Path::new(PATH), OpenMode::ReadWrite).unwrap());
    again.recover(Path::new("/d")).unwrap();
    (content(&*disk), disk.exists(Path::new(OTHER)).unwrap())
}

const OTHER: &str = "/d/g";

/// Verifies: [DESIGN] RULES.md D4040. A batch prepared for a checkpoint is
/// the file's after a crash once the image of that checkpoint, or of a
/// later one, is recorded, written and removal alike, and is thrown away
/// while the newest image recorded is of an earlier checkpoint, or none
/// is, the files left as the last commit left them.
#[test]
fn a_prepared_batch_is_the_files_only_once_its_image_is_recorded() {
    let committed = [vec![1_u8; 4_000], vec![2_u8; 100], vec![1_u8; 900], vec![0_u8; 1_000]].concat();
    assert_eq!(crashed_prepared(Some(AT)), (committed.clone(), false), "its image recorded");
    assert_eq!(crashed_prepared(Some(AT + 1)), (committed, false), "a later one recorded");
    assert_eq!(crashed_prepared(Some(AT - 1)), (vec![1_u8; 5_000], true), "an earlier one the newest");
    assert_eq!(crashed_prepared(None), (vec![1_u8; 5_000], true), "none recorded");
}

/// Verifies: [DESIGN] RULES.md D4040. A batch prepared is neither committed
/// nor sealed over until the file system is told its checkpoint's image is
/// recorded, each refused with SQLCODE -915 and the file left as it was;
/// once told, its commit appends nothing to its side file, ended whole and
/// synced as it was prepared, and the file holds the batch.
#[test]
fn a_prepared_batch_waits_for_its_image() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    shadows.commit().unwrap();
    file.write_all_at(&[3_u8; 100], 0).unwrap();
    shadows.seal().unwrap();
    shadows.sealed_for(AT);
    shadows.prepare_sealed(AT).unwrap();
    let shadow = Arc::clone(lock_builtin(&shadows.files).get(Path::new(PATH)).unwrap());
    let sealed = read(&shadow.pending).unwrap().sealed.clone().unwrap();
    let syncs = || sealed.side.blocks.as_ref().unwrap().counts().syncs;
    let prepared = syncs();
    assert_eq!(shadows.commit_sealed().err().map(|e| e.code), Some(Code::Io), "not decided");
    assert_eq!(shadows.seal().err().map(|e| e.code), Some(Code::Io), "nor sealed over");
    shadows.decide(AT - 1);
    assert_eq!(shadows.commit_sealed().err().map(|e| e.code), Some(Code::Io), "an earlier one decided");
    assert!(content(&*disk).is_empty(), "the file as it was");
    shadows.decide(AT);
    shadows.commit_sealed().unwrap();
    assert_eq!(syncs(), prepared, "the image its commit, nothing appended");
    assert_eq!(content(&*disk), vec![3_u8; 100]);
    shadows.seal().unwrap();
}

/// Verifies: [DESIGN] RULES.md D4040, files a build before it left. A
/// side file ended in a commit block and no prepared block, as a checkpoint
/// of such a build crashed after its commit block leaves it, is copied in
/// whatever image is decided, an earlier one or none, so the checkpoint it
/// committed is not lost; one ended in neither is thrown away, as before.
#[test]
fn a_batch_committed_by_an_earlier_build_is_kept() {
    for decided in [None, Some(0), Some(AT)] {
        for committed in [true, false] {
            let disk = disk();
            {
                let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
                let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
                file.write_all_at(&[1_u8; 100], 0).unwrap();
                shadows.commit().unwrap();
                file.write_all_at(&[4_u8; 100], 0).unwrap();
                shadows.seal().unwrap();
                if committed {
                    crash_after_commit_block(&shadows, PATH, file::closing_ops);
                }
            }
            let again = ShadowFileSystem::new(Arc::clone(&disk), hash());
            if let Some(through) = decided {
                again.decide(through);
            }
            drop(again.open(Path::new(PATH), OpenMode::ReadWrite).unwrap());
            let want = if committed { [4_u8; 100] } else { [1_u8; 100] };
            assert_eq!(content(&*disk), want, "{decided:?} {committed}");
        }
    }
}
