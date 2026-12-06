//! Unit tests of shadow files. Reads see writes, a commit makes them the
//! file's, a crash before a commit loses them and after one keeps them, a
//! side file damaged at its end is cut, and files are made and removed at
//! commits (RULES.md R-TEST-1, R-TEST-2, R-TEST-7).

use super::file::RUN_BYTES;
use super::side::{KIND_SIZE, Op, decode, encode};
use super::*;
use crate::disk::memory::MemoryFileSystem;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::sync::read;

fn hash() -> Arc<dyn HashFunction> {
    Arc::new(Crc::new(CRC32_ISCSI).unwrap())
}

/// A memory file system standing for the disk, with the directory `/d`. A
/// new shadowing file system over the same disk is a restart.
fn disk() -> Arc<dyn FileSystem> {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    fs.create_dir_all(Path::new("/d")).unwrap();
    fs
}

const PATH: &str = "/d/f";

/// The whole content of the file at `path` on `fs`, as it is.
fn content_of(fs: &dyn FileSystem, path: &str) -> Vec<u8> {
    let file = fs.open(Path::new(path), OpenMode::ReadOnly).unwrap();
    let mut out = vec![0_u8; usize::try_from(file.size().unwrap()).unwrap()];
    file.read_exact_at(&mut out, 0).unwrap();
    out
}

/// The whole content of the file at `PATH` on `fs`, as it is.
fn content(fs: &dyn FileSystem) -> Vec<u8> {
    content_of(fs, PATH)
}

/// Ends the side file of the batch the file at `path` sealed with `last`
/// and a commit block, durably, and goes no further. It stands for a crash
/// after the commit block, before the file is touched.
fn crash_after_commit_block(shadows: &ShadowFileSystem, path: &str, last: impl Fn(&file::Sealed) -> Vec<Op>) {
    let shadow = Arc::clone(lock_builtin(&shadows.files).get(Path::new(path)).unwrap());
    let sealed = read(&shadow.pending).unwrap().sealed.clone().unwrap();
    shadow.end_side(&sealed, &last(&sealed)).unwrap();
}

/// Verifies: [DESIGN] RULES.md D30, shadow files. Writes across granules,
/// unaligned, are read back as written, the file not made; growing reads
/// zeros; shrinking forgets what is past the size, and growing again reads
/// zeros there; a commit makes the file, holding exactly what was written.
#[test]
fn a_commit_makes_writes_the_files() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    file.write_all_at(&[7_u8; 10_000], 3).unwrap();
    file.write_all_at(b"middle", 5_000).unwrap();
    assert_eq!(file.size().unwrap(), 10_003);
    let mut back = vec![0_u8; 10_003];
    file.read_exact_at(&mut back, 0).unwrap();
    let mut expected = [vec![0_u8; 3], vec![7_u8; 10_000]].concat();
    expected[5_000..5_006].copy_from_slice(b"middle");
    assert_eq!(back, expected);
    assert!(!disk.exists(Path::new(PATH)).unwrap(), "the file is not made");
    assert!(shadows.exists(Path::new(PATH)).unwrap(), "though it is there as written");
    file.set_size(5_003).unwrap();
    file.set_size(9_000).unwrap();
    let mut grown = vec![1_u8; 9_000];
    file.read_exact_at(&mut grown, 0).unwrap();
    assert_eq!(&grown[..5_003], &expected[..5_003]);
    assert!(grown[5_003..].iter().all(|&b| b == 0), "past the size, zeros");
    assert_eq!(file.read_at(&mut [0_u8; 10], 9_000).unwrap(), 0, "the end");
    shadows.commit().unwrap();
    assert_eq!(content(&*disk), grown);
    shadows.commit().unwrap();
    assert_eq!(content(&*disk), grown, "nothing to commit");
}

/// Verifies: [DESIGN] RULES.md D30, shadow files across a crash. What was
/// written and not committed is gone, the file as the last commit left
/// it; a commit whose commit block was durable when the crash came, before
/// the file was written, is completed on opening.
#[test]
fn a_crash_keeps_the_last_commit() {
    let disk = disk();
    {
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(b"committed", 0).unwrap();
        shadows.commit().unwrap();
        file.write_all_at(b"LOST", 0).unwrap();
        file.write_all_at(&[9_u8; 5_000], 20).unwrap();
    }
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::ReadWrite).unwrap();
    let mut back = vec![0_u8; 9];
    file.read_exact_at(&mut back, 0).unwrap();
    assert_eq!((back.as_slice(), file.size().unwrap()), (b"committed".as_slice(), 9));
    file.write_all_at(b"KEPT", 0).unwrap();
    file.write_all_at(&[5_u8; 100], 9).unwrap();
    shadows.seal().unwrap();
    crash_after_commit_block(&shadows, PATH, |sealed| vec![Op::Limit(sealed.side.limit), Op::Size(sealed.size)]);
    drop((file, shadows));
    assert_eq!(&content(&*disk)[..4], b"comm", "not yet in the file");
    let again = ShadowFileSystem::new(Arc::clone(&disk), hash());
    drop(again.open(Path::new(PATH), OpenMode::ReadWrite).unwrap());
    assert_eq!(content(&*disk), [b"KEPTitted".as_slice(), &[5_u8; 100]].concat());
}

/// Verifies: [DESIGN] RULES.md D30, sealing. What is written after a seal
/// is read back at once, but not committed with the sealed batch; it is
/// lost in a crash after that commit, and committed by the next.
#[test]
fn writes_after_a_seal_wait_for_the_next_commit() {
    let disk = disk();
    {
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(b"sealed", 0).unwrap();
        shadows.seal().unwrap();
        file.write_all_at(b"LATER!", 0).unwrap();
        file.write_all_at(b"+", 6).unwrap();
        shadows.commit_sealed().unwrap();
        assert_eq!(content(&*disk), b"sealed", "the sealed batch alone");
        let mut back = vec![0_u8; 7];
        file.read_exact_at(&mut back, 0).unwrap();
        assert_eq!(back, b"LATER!+", "reads see the newest");
        shadows.commit_sealed().unwrap();
        assert_eq!(content(&*disk), b"sealed", "nothing sealed: nothing committed");
    }
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::ReadWrite).unwrap();
    assert_eq!(file.size().unwrap(), 6, "the later writes were lost");
    file.write_all_at(b"LATER!+", 0).unwrap();
    shadows.seal().unwrap();
    shadows.seal().unwrap();
    assert_eq!(content(&*disk), b"LATER!+", "a batch sealed is committed before the next is sealed");
}

/// Verifies: [DESIGN] RULES.md D30, limits. A file cut over what a commit
/// put in it, and grown again, reads zeros where it was cut, before and
/// after the next commit.
#[test]
fn a_file_cut_and_grown_reads_zeros() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    file.write_all_at(&[7_u8; 10_000], 0).unwrap();
    shadows.commit().unwrap();
    file.set_size(5_000).unwrap();
    file.set_size(9_000).unwrap();
    file.write_all_at(b"end", 8_997).unwrap();
    let expected = [vec![7_u8; 5_000], vec![0_u8; 3_997], b"end".to_vec()].concat();
    let mut back = vec![1_u8; 9_000];
    file.read_exact_at(&mut back, 0).unwrap();
    assert_eq!(back, expected, "before the commit");
    shadows.commit().unwrap();
    assert_eq!(content(&*disk), expected, "after it");
}

/// What the file at `PATH` on `disk` holds once `shadows` is sealed, its
/// side file ended, the file not yet touched, and it is opened
/// again.
fn recovered(disk: &Arc<dyn FileSystem>, shadows: ShadowFileSystem) -> Vec<u8> {
    shadows.seal().unwrap();
    crash_after_commit_block(&shadows, PATH, file::closing_ops);
    drop(shadows);
    let again = ShadowFileSystem::new(Arc::clone(disk), hash());
    drop(again.open(Path::new(PATH), OpenMode::ReadWrite).unwrap());
    content(&**disk)
}

/// Verifies: [DESIGN] RULES.md D30, limits. A granule written to the side
/// file, then cut and not written again, is not brought back by a crash
/// after the commit block, which copies the side file. A granule written
/// again after the cut is. Without the stale granules, the case not written
/// again would bring back the bytes cut, with no error.
#[test]
fn a_crash_after_the_commit_block_keeps_what_was_cut() {
    let cut = |again: Option<&[u8]>| {
        let disk = disk();
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(&[7_u8; 10_003], 0).unwrap();
        file.set_size(5_003).unwrap();
        file.set_size(9_000).unwrap();
        if let Some(end) = again {
            file.write_all_at(end, 8_997).unwrap();
        }
        recovered(&disk, shadows)
    };
    assert_eq!(cut(Some(b"end")), [vec![7_u8; 5_003], vec![0_u8; 3_994], b"end".to_vec()].concat(), "written again after the cut");
    assert_eq!(cut(None), [vec![7_u8; 5_003], vec![0_u8; 3_997]].concat(), "not written again");
}

/// Verifies: [DESIGN] RULES.md D30, limits. A cut while writes are
/// held makes the granules already in the side file stale, and what is
/// held after it stands, across a crash after the commit block.
#[test]
fn a_crash_keeps_a_cut_made_while_writes_are_held() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    file.write_all_at(&[7_u8; 14_000], 0).unwrap();
    shadows.hold().unwrap();
    file.set_size(5_003).unwrap();
    file.set_size(13_000).unwrap();
    file.write_all_at(b"end", 12_997).unwrap();
    let cut = recovered(&disk, shadows);
    assert_eq!(cut, [vec![7_u8; 5_003], vec![0_u8; 7_994], b"end".to_vec()].concat());
}

/// Verifies: [DESIGN] RULES.md D30, shadow files. Bytes a crash left half
/// written at the end of a side file are cut, the blocks before them
/// standing; a malformed block is refused with SQLCODE -916; a name
/// ending as a side file's is refused with SQLCODE -910.
#[test]
fn a_damaged_side_file_is_cut() {
    let disk = disk();
    {
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        shadows.commit().unwrap();
        file.write_all_at(b"x", 0).unwrap();
    }
    let side = disk.open(&side_path(Path::new(PATH), 1), OpenMode::ReadWrite).unwrap();
    let end = side.size().unwrap();
    side.write_all_at(&[0xAB_u8; 7], end).unwrap();
    drop(side);
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::ReadWrite).unwrap();
    assert_eq!(file.size().unwrap(), 0, "nothing was committed");
    assert!(!disk.exists(&side_path(Path::new(PATH), 1)).unwrap(), "thrown away");
    for bad in [vec![9_u8], vec![KIND_SIZE], [encode(&Op::Commit), vec![0_u8]].concat()] {
        assert_eq!(decode(&bad).err().map(|e| e.code), Some(Code::Corrupt), "{bad:?}");
    }
    let named = |path: &str| shadows.open(Path::new(path), OpenMode::CreateNew).err().map(|e| e.code);
    assert_eq!((named("/d/g.shadow0"), named("/d/g.SHADOW1"), named("/d/.shadow0")), (Some(Code::Api), Some(Code::Api), None));
    assert_eq!(shadows.remove(Path::new("/d/f.shadow1")).err().map(|e| e.code), Some(Code::Api));
}

/// Verifies: [DESIGN] RULES.md D30, holding. Writes held are read back at
/// once and touch neither the file nor its side file; sealed and committed,
/// they reach the file, after what was written before them to the same
/// granule; held writes given up go to the side file; a file opened while
/// writes are held is held too.
#[test]
fn held_writes_reach_the_file_at_the_commit() {
    let disk = disk();
    let side_size = |on: &dyn FileSystem, which| on.open(&side_path(Path::new(PATH), which), OpenMode::ReadOnly).unwrap().size().unwrap();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    file.write_all_at(b"older", 0).unwrap();
    let before = side_size(&*disk, 0);
    shadows.hold().unwrap();
    file.write_all_at(b"NEW", 0).unwrap();
    file.write_all_at(&[3_u8; 5_000], 10).unwrap();
    let opened = shadows.open(Path::new("/d/held"), OpenMode::CreateNew).unwrap();
    opened.write_all_at(b"held", 0).unwrap();
    assert_eq!(side_size(&*disk, 0), before, "held in memory");
    assert!(!disk.exists(&side_path(Path::new("/d/held"), 0)).unwrap(), "held too");
    let mut back = vec![0_u8; 5];
    file.read_exact_at(&mut back, 0).unwrap();
    assert_eq!(back, b"NEWer");
    shadows.seal().unwrap();
    file.write_all_at(b"x", 0).unwrap();
    shadows.commit_sealed().unwrap();
    assert_eq!(content(&*disk), [b"NEWer\0\0\0\0\0".as_slice(), &[3_u8; 5_000]].concat());
    assert_eq!(content_of(&*disk, "/d/held"), b"held");
    shadows.hold().unwrap();
    file.write_all_at(b"given up", 0).unwrap();
    shadows.release().unwrap();
    assert!(side_size(&*disk, 1) > 0, "released to the side file");
    let mut given_up = vec![0_u8; 8];
    file.read_exact_at(&mut given_up, 0).unwrap();
    assert_eq!(given_up, b"given up");
}

/// Changes bytes of the first block's content in side file `which` of
/// `PATH` on `disk`, which holds a block of granule 0 and then one of
/// granule 2. It stands for a block a crash tore as it was written over,
/// among valid blocks.
fn tear_first_block(disk: &Arc<dyn FileSystem>, which: usize) {
    let side = disk.open(&side_path(Path::new(PATH), which), OpenMode::ReadWrite).unwrap();
    side.write_all_at(&[0xAB_u8; 64], crate::disk::block::HEADER_LEN + 128).unwrap();
}

/// Verifies: [DESIGN] RULES.md D30, D3490, shadow files. A granule
/// written again takes the block it had, so the side file holds it once,
/// and reads and a commit see the newest; written after a cut, it takes
/// the block it had again, and stays the file's.
#[test]
fn a_granule_written_again_takes_its_block() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    file.write_all_at(&[1_u8; 100], 0).unwrap();
    file.write_all_at(&[2_u8; 100], side::offset(1)).unwrap();
    let once = shadows.pending_bytes();
    for round in 3_u8..50 {
        file.write_all_at(&[round; 100], 0).unwrap();
    }
    assert_eq!(shadows.pending_bytes(), once, "held once");
    let mut back = [0_u8; 1];
    file.read_exact_at(&mut back, 0).unwrap();
    assert_eq!(back, [49]);
    file.set_size(0).unwrap();
    file.write_all_at(&[7_u8; 100], 0).unwrap();
    assert_eq!(shadows.pending_bytes(), once, "a cut kept its block");
    shadows.commit().unwrap();
    assert_eq!(content(&*disk), [7_u8; 100]);
}

/// Verifies: [DESIGN] RULES.md D30, shadow files. A block a crash tore as
/// it was written over, valid blocks after it, in a side file with no
/// commit block, is no damage. The file opens as its last commit left it,
/// and the side file is thrown away.
#[test]
fn a_block_torn_as_it_was_written_over_loses_the_uncommitted() {
    let disk = disk();
    {
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(b"kept", 0).unwrap();
        shadows.commit().unwrap();
        file.write_all_at(&[1_u8; 100], 0).unwrap();
        file.write_all_at(&[2_u8; 100], side::offset(2)).unwrap();
    }
    tear_first_block(&disk, 1);
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::ReadWrite).unwrap();
    assert_eq!(file.size().unwrap(), 4);
    assert_eq!(content(&*disk), b"kept");
    assert!(!disk.exists(&side_path(Path::new(PATH), 1)).unwrap(), "thrown away");
}

/// Verifies: [DESIGN] RULES.md D30, shadow files. A side file with a
/// commit block was synced before it, the sync counted. So a block found
/// invalid before that commit block is damage, and is refused with SQLCODE
/// -916, the side file kept.
#[test]
fn a_block_damaged_before_a_commit_block_is_refused() {
    let disk = disk();
    {
        let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        shadows.commit().unwrap();
        file.write_all_at(&[1_u8; 100], 0).unwrap();
        file.write_all_at(&[2_u8; 100], side::offset(2)).unwrap();
        shadows.seal().unwrap();
        let shadow = Arc::clone(lock_builtin(&shadows.files).get(Path::new(PATH)).unwrap());
        let sealed = read(&shadow.pending).unwrap().sealed.clone().unwrap();
        let syncs = || sealed.side.blocks.as_ref().unwrap().counts().syncs;
        let before = syncs();
        crash_after_commit_block(&shadows, PATH, file::closing_ops);
        assert_eq!(syncs(), before + 2, "synced before the commit block, and after");
    }
    tear_first_block(&disk, 1);
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    assert_eq!(shadows.open(Path::new(PATH), OpenMode::ReadWrite).err().map(|e| e.code), Some(Code::Corrupt));
    assert!(disk.exists(&side_path(Path::new(PATH), 1)).unwrap(), "kept, for its operator");
}

// A side file bounded by its file, split out for size (RULES.md R-SIZE-2).
mod bounded;
// Files made and removed at commits, split out for size (RULES.md R-SIZE-2).
mod made;
// Whole granules written as runs, split out for size (RULES.md R-SIZE-2).
mod runs;
// Granules read from side files, split out for size (RULES.md R-SIZE-2).
mod reads;
// Batches prepared for a checkpoint, split out for size (RULES.md R-SIZE-2).
mod prepared;

/// Verifies: [DESIGN] RULES.md D30, shadow files. A granule written in
/// part after a commit keeps the rest the file holds, read from the file
/// below its size at that commit, the last granule as the first; one past
/// that size reads zeros.
#[test]
fn a_granule_written_in_part_keeps_the_rest_of_the_file() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    let size = GRANULE * 4;
    file.write_all_at(&vec![5_u8; size], 0).unwrap();
    shadows.commit().unwrap();
    for at in [0, size - 1] {
        file.write_all_at(b"x", u64::try_from(at).unwrap()).unwrap();
    }
    file.write_all_at(b"y", u64::try_from(size + 1).unwrap()).unwrap();
    let mut expected = vec![5_u8; size + 2];
    expected[0] = b'x';
    expected[size - 1] = b'x';
    expected[size] = 0;
    expected[size + 1] = b'y';
    let mut back = vec![1_u8; size + 2];
    file.read_exact_at(&mut back, 0).unwrap();
    assert_eq!(back, expected, "before the commit");
    shadows.commit().unwrap();
    assert_eq!(content(&*disk), expected, "after it");
}

/// Verifies: [DESIGN] RULES.md D409, a read across granules, some written
/// since the last commit and the rest the file's, reads each run of the
/// file's at its own place, unaligned too, the newest written between.
#[test]
fn a_read_takes_the_files_runs_around_what_was_written() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
    let granule = |b: u8| vec![b; GRANULE];
    let committed: Vec<u8> = (1..=5_u8).flat_map(granule).collect();
    file.write_all_at(&committed, 0).unwrap();
    shadows.commit().unwrap();
    file.write_all_at(&granule(0xEE), side::offset(2)).unwrap();
    let mut back = vec![0_u8; 5 * GRANULE];
    file.read_exact_at(&mut back, 0).unwrap();
    let expected: Vec<u8> = [1, 2, 0xEE, 4, 5].into_iter().flat_map(granule).collect();
    assert_eq!(back, expected, "the file's runs around the granule written");
    let mut part = vec![0_u8; 3 * GRANULE];
    file.read_exact_at(&mut part, 1_000).unwrap();
    assert_eq!(part, expected[1_000..1_000 + 3 * GRANULE], "unaligned");
}

/// Verifies: [DESIGN] RULES.md D811. The granules held for a commit close
/// its side file as runs, those next to each other one op up to
/// `RUN_BYTES`, not one each; a crash after the commit block, which copies
/// the side file, and the commit itself, which writes the runs, both leave
/// the file as written.
///
/// MC/DC of `extends`, with conditions next and short. Granule 1 after 0
/// extends (both true). Granule 10 after the run ending at 3 does not (next
/// false, short true). The granule after a full run of `RUN_BYTES` does not
/// (next true, short false). Of the write's `!run.is_empty() && !extends`,
/// the first granule starts a run (empty), granule 1 joins one (not empty,
/// extending), and granule 10 ends one (neither empty nor extending). Of
/// the closing's `run.as_mut()` and `extends`, the same three cases are no
/// run, a run extended, and a run not.
#[test]
fn held_granules_close_the_side_file_in_runs() {
    let granule = u64::try_from(GRANULE).unwrap();
    let full = u64::try_from(RUN_BYTES.checked_div(GRANULE).unwrap()).unwrap();
    let written = |shadows: &ShadowFileSystem| {
        shadows.hold().unwrap();
        let file = shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap();
        file.write_all_at(&[5_u8; 3 * GRANULE], 0).unwrap();
        file.write_all_at(&[6_u8; GRANULE], 10 * granule).unwrap();
        file.write_all_at(&vec![7_u8; RUN_BYTES + GRANULE], 20 * granule).unwrap();
        shadows.seal().unwrap();
    };
    let expected =
        [vec![5_u8; 3 * GRANULE], vec![0_u8; 7 * GRANULE], vec![6_u8; GRANULE], vec![0_u8; 9 * GRANULE], vec![7_u8; RUN_BYTES + GRANULE]]
            .concat();
    let committed = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&committed), hash());
    written(&shadows);
    let shadow = Arc::clone(lock_builtin(&shadows.files).get(Path::new(PATH)).unwrap());
    let sealed = read(&shadow.pending).unwrap().sealed.clone().unwrap();
    let runs: Vec<(u64, usize)> = file::closing_ops(&sealed)
        .iter()
        .filter_map(|op| if let Op::Granule(first, content) = op { Some((*first, content.len())) } else { None })
        .collect();
    let after = 20 + full;
    assert_eq!(runs, [(0, 3 * GRANULE), (10, GRANULE), (20, RUN_BYTES), (after, GRANULE)]);
    shadows.commit_sealed().unwrap();
    assert_eq!(content(&*committed), expected, "committed");
    let crashed = disk();
    let crashing = ShadowFileSystem::new(Arc::clone(&crashed), hash());
    written(&crashing);
    crash_after_commit_block(&crashing, PATH, file::closing_ops);
    drop(crashing);
    drop(ShadowFileSystem::new(Arc::clone(&crashed), hash()).open(Path::new(PATH), OpenMode::ReadWrite).unwrap());
    assert_eq!(content(&*crashed), expected, "copied from the side file after a crash");
}

/// Verifies: [DESIGN] RULES.md D30, D162. A tree holding a file the
/// shadowing file system keeps is neither renamed nor removed (SQLCODE
/// -910), as a commit still writes that file at its path. A tree of none
/// is renamed and removed in the file system it wraps. This is a
/// regression test. Both once went to the operating system's file system,
/// whatever was wrapped.
#[test]
fn a_tree_of_kept_files_is_not_moved_and_another_is_moved_within() {
    let disk = disk();
    let shadows = ShadowFileSystem::new(Arc::clone(&disk), hash());
    drop(shadows.open(Path::new(PATH), OpenMode::CreateNew).unwrap());
    assert_eq!(shadows.rename(Path::new("/d"), Path::new("/e")).unwrap_err().code, Code::Api);
    assert_eq!(shadows.rename(Path::new("/x"), Path::new("/d")).unwrap_err().code, Code::Api, "into a tree it keeps");
    assert_eq!(shadows.remove_tree(Path::new("/d")).unwrap_err().code, Code::Api);
    disk.create_dir_all(Path::new("/s")).unwrap();
    drop(disk.open(Path::new("/s/g"), OpenMode::CreateNew).unwrap());
    shadows.rename(Path::new("/s"), Path::new("/t")).unwrap();
    assert!(disk.exists(Path::new("/t/g")).unwrap() && !disk.exists(Path::new("/s/g")).unwrap(), "renamed on the disk it wraps");
    shadows.remove_tree(Path::new("/t")).unwrap();
    assert!(!disk.exists(Path::new("/t/g")).unwrap(), "removed from it");
}
