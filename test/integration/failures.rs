//! The storage foundation's failure paths (RULES.md D30), with a file
//! system that injects faults. The tests cover what the pager, block files,
//! the log and the buffer pool do when an open, read, write, sync or removal
//! fails, and that each is usable once the fault has passed.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::disk::block::{BlockFile, BlockOptions};
use turborel::disk::buffer::{BufferPool, Clock};
use turborel::disk::encoding::Pipeline;
use turborel::disk::io::{Durability, FileSystem};
use turborel::disk::pager::{Extent, PageId, Pager};
use turborel::error::Code;
use turborel::log::{FileLog, FileLogOptions, Log, Lsn};
use turborel::value::{Decimal, Value};

use crate::common::{Kept, Scratch, crc32c, small_segments};
use crate::faults::{FaultyFs, Op, Rule};

/// 4 KiB pages.
const PAGE: u32 = 4096;
/// Bytes before page 0, the header's fields and its two meta slots in a
/// 4 KiB sector each.
const HEADER: u64 = 3 * 4096;
/// The most content a page holds inline. Content past it overflows.
const INLINE: usize = 4084 - 24;

fn pager(fs: &dyn FileSystem, path: &Path) -> Pager {
    Pager::create(fs, path, crc32c(), Pipeline::none(), PAGE).unwrap()
}

fn read(pager: &Pager, id: u64) -> turborel::error::Result<Vec<u8>> {
    let mut content = Vec::new();
    pager.read(PageId(id), &mut content)?;
    Ok(content)
}

/// Verifies: [DESIGN] RULES.md D30, pager. When writing a page fails after
/// its overflow pages were written, the write fails with SQLCODE -915, the
/// overflow pages are free again, and the page reads as before; a failed
/// read is reported, not taken for content.
#[test]
fn a_failed_page_write_changes_nothing() {
    let scratch = Scratch::new("failures-page-write");
    let (fs, faults) = FaultyFs::with_faults();
    let pager = pager(&*fs, &scratch.path("p"));
    pager.allocate(1);
    pager.write(PageId(0), b"before").unwrap();
    let free = pager.free_pages();
    // The overflow pages are one extent, one write; the page's write fails.
    faults.inject(Rule::fail(Op::Write).after(1).times(1));
    let failed = pager.write(PageId(0), &vec![7; INLINE * 3]);
    assert_eq!(failed.err().map(|e| e.code), Some(Code::Io));
    assert_eq!(read(&pager, 0).unwrap(), b"before");
    assert_eq!(pager.free_pages(), free + pager.page_count() - 1, "the overflow pages are free again");
    faults.inject(Rule::fail(Op::Read).times(1));
    assert_eq!(read(&pager, 0).err().map(|e| e.code), Some(Code::Io));
    assert_eq!(read(&pager, 0).unwrap(), b"before");
    assert_eq!(faults.injected(), 2);
}

/// Verifies: [DESIGN] RULES.md D30, pager. When `sync` fails writing the
/// free list's trunk, or flushing, or writing the meta slot, it reports
/// SQLCODE -915, the previous record stays current (a reopened file has the
/// free list of the last sync that succeeded), and the next sync, the fault
/// passed, records the free list.
#[test]
fn a_failed_pager_sync_keeps_the_previous_record() {
    let scratch = Scratch::new("failures-page-sync");
    let path = scratch.path("p");
    let (fs, faults) = FaultyFs::with_faults();
    let pager = pager(&*fs, &path);
    pager.allocate(10);
    pager.write(PageId(9), b"last").unwrap();
    pager.free(&[Extent { start: PageId(2), count: 3 }]).unwrap();
    pager.sync(Durability::Data).unwrap();
    let rules = [Rule::fail(Op::Write).at_or_past(HEADER), Rule::fail(Op::Sync), Rule::fail(Op::Write).below(HEADER)];
    for (page, rule) in (5..).zip(rules) {
        // Pages 5, 6 and 7 are the test's own, never the pager's trunk.
        pager.free(&[Extent { start: PageId(page), count: 1 }]).unwrap();
        faults.inject(rule.times(1));
        assert_eq!(pager.sync(Durability::Data).err().map(|e| e.code), Some(Code::Io));
        let (reopened, recovery) = Pager::open(&*fs, &path, &[crc32c()], &[]).unwrap();
        drop(reopened);
        assert_eq!(recovery.free + 1, pager.free_pages(), "page {page}'s freeing is not recorded");
        pager.sync(Durability::Data).unwrap();
        let (reopened, recovery) = Pager::open(&*fs, &path, &[crc32c()], &[]).unwrap();
        drop(reopened);
        assert_eq!(recovery.free, pager.free_pages(), "recorded once the fault passed");
    }
    assert_eq!(faults.injected(), 3);
}

/// Verifies: [DESIGN] RULES.md D30, pager. Freeing a page the pager uses for
/// its free list is refused with SQLCODE -910, freeing nothing.
///
/// Regression test (R-TEST-7). The test of failed syncs freed a page the
/// pager had taken for its free list's trunk, and the free list was lost.
#[test]
fn the_pagers_own_pages_cannot_be_freed() {
    let scratch = Scratch::new("failures-page-own");
    let (fs, _) = FaultyFs::with_faults();
    let pager = pager(&*fs, &scratch.path("p"));
    pager.allocate(10);
    pager.write(PageId(9), b"last").unwrap();
    pager.free(&[Extent { start: PageId(2), count: 3 }]).unwrap();
    pager.sync(Durability::Data).unwrap();
    let free = pager.free_pages();
    // The record took page 2, the first free page, for its trunk.
    assert_eq!(pager.free(&[Extent { start: PageId(2), count: 1 }]).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(pager.free_pages(), free);
    assert!(Pager::open(&*fs, &scratch.path("p"), &[crc32c()], &[]).is_ok());
}

/// Verifies: [DESIGN] RULES.md D30, pager. When zeroing freed pages fails,
/// `free` reports SQLCODE -915 and the pages stay allocated and readable.
#[test]
fn a_failed_free_keeps_the_pages() {
    let scratch = Scratch::new("failures-page-free");
    let (fs, faults) = FaultyFs::with_faults();
    let pager = pager(&*fs, &scratch.path("p"));
    pager.allocate(2);
    pager.write(PageId(1), b"kept").unwrap();
    faults.inject(Rule::fail(Op::Write).times(1));
    assert_eq!(pager.free(&[Extent { start: PageId(1), count: 1 }]).err().map(|e| e.code), Some(Code::Io));
    assert_eq!((pager.free_pages(), read(&pager, 1).unwrap()), (0, b"kept".to_vec()));
}

/// Verifies: [DESIGN] RULES.md D30, pager. A `sync` that records the free
/// list but cannot cut the free pages off the end of the file reports
/// SQLCODE -915, and the new record is current. The next sync frees the
/// trunk pages of that record, so no page is lost, and a reopened file has
/// the free list of the last sync.
///
/// Regression test (R-TEST-7). The failed cut left the previous record
/// current in memory. Its trunk pages were never freed, and the next sync
/// wrote the slot that was already current.
#[test]
fn a_failed_cut_keeps_the_new_record() {
    let scratch = Scratch::new("failures-page-cut");
    let path = scratch.path("p");
    let (fs, faults) = FaultyFs::with_faults();
    let pager = pager(&*fs, &path);
    pager.allocate(10);
    pager.write(PageId(6), b"last kept").unwrap();
    pager.sync(Durability::Data).unwrap();
    let used = pager.page_count() - pager.free_pages();
    // Page 2 is a free run the record lists, so the record needs a trunk
    // page. Pages 7 to 9 end the file and are cut instead.
    pager.free(&[Extent { start: PageId(2), count: 1 }, Extent { start: PageId(7), count: 3 }]).unwrap();
    faults.inject(Rule::fail(Op::SetSize).times(1));
    assert_eq!(pager.sync(Durability::Data).err().map(|e| e.code), Some(Code::Io));
    pager.sync(Durability::Data).unwrap();
    assert_eq!(pager.free_pages(), 1, "the trunk page of the record whose cut failed is free again");
    assert_eq!(pager.page_count() - pager.free_pages(), used - 4 + 1, "the pages freed less one trunk page");
    let (reopened, recovery) = Pager::open(&*fs, &path, &[crc32c()], &[]).unwrap();
    drop(reopened);
    assert_eq!(recovery.free, pager.free_pages());
    assert_eq!(faults.injected(), 1);
}

/// Verifies: [DESIGN] RULES.md D30, D56. A pager file, scratch or not, or a
/// block file, whose header cannot be written, or that cannot be synced,
/// is refused with SQLCODE -915 and removed, so it may be made again once
/// the fault passes.
///
/// Regression test (R-TEST-7). The half-made file was left, a spill file
/// leaked, and making it again was refused as it existed.
#[test]
fn a_file_half_made_is_removed() {
    let scratch = Scratch::new("failures-half-made-files");
    let (fs, faults) = FaultyFs::with_faults();
    let path = scratch.path("f");
    let make: [&dyn Fn() -> turborel::error::Result<()>; 3] = [
        &|| Pager::create(&*fs, &path, crc32c(), Pipeline::none(), PAGE).map(drop),
        &|| Pager::create_scratch(&*fs, &path, crc32c(), &Arc::default(), PAGE).map(drop),
        &|| BlockFile::create(&*fs, &path, crc32c(), Pipeline::none(), BlockOptions::default()).map(drop),
    ];
    for (n, made) in make.iter().enumerate() {
        let op = if n == 1 { Op::Write } else { Op::Sync };
        faults.inject(Rule::fail(op).times(1));
        assert_eq!(made().err().map(|e| e.code), Some(Code::Io), "{n}");
        assert!(!path.exists(), "{n}: removed");
        made().unwrap();
        std::fs::remove_file(&path).unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D30, D56, file log. A log never synced
/// (`Durability::None`, the undo log's) syncs nothing as it makes its
/// segments or removes them. With every sync failing, it is made, rotates
/// and truncates. One that syncs is refused as it is made.
///
/// Regression test (R-TEST-7). The undo log synced each segment it made,
/// and its directory at each truncation.
#[test]
fn a_log_never_synced_syncs_nothing() {
    let scratch = Scratch::new("failures-unsynced-log");
    let (fs, faults) = FaultyFs::with_faults();
    faults.inject(Rule::fail(Op::Sync));
    faults.inject(Rule::fail(Op::SyncDir));
    let unsynced = FileLogOptions { durability: Durability::None, ..small_segments() };
    let log = FileLog::create(Arc::clone(&fs), &scratch.path("undo"), crc32c(), unsynced).unwrap();
    let last = (0..30_u8).map(|n| log.append(&[n; 400]).unwrap()).last().unwrap();
    assert!(log.counts().rotations > 1);
    log.truncate_before(last).unwrap();
    assert_eq!(faults.injected(), 0, "no sync asked");
    assert_eq!(FileLog::create(Arc::clone(&fs), &scratch.path("log"), crc32c(), small_segments()).err().map(|e| e.code), Some(Code::Io));
}

/// Verifies: [DESIGN] RULES.md D30, block manager. A failed sync or read is
/// reported with SQLCODE -915, and the block reads once the fault passes;
/// opening fails, with SQLCODE -915 or -916, when its open, size or read does.
#[test]
fn block_file_faults_are_reported() {
    let scratch = Scratch::new("failures-blocks");
    let path = scratch.path("b");
    let (fs, faults) = FaultyFs::with_faults();
    let blocks = BlockFile::create(&*fs, &path, crc32c(), Pipeline::none(), BlockOptions::default()).unwrap();
    let id = blocks.append(b"block").unwrap();
    faults.inject(Rule::fail(Op::Sync).times(1));
    assert_eq!(blocks.sync(Durability::Data).err().map(|e| e.code), Some(Code::Io));
    faults.inject(Rule::fail(Op::Read).times(1));
    assert_eq!(blocks.read(id).err().map(|e| e.code), Some(Code::Io));
    assert_eq!(blocks.read(id).unwrap(), b"block");
    drop(blocks);
    for op in [Op::Open, Op::Size, Op::Read] {
        faults.inject(Rule::fail(op).times(1));
        let opened = BlockFile::open(&*fs, &path, &[crc32c()], &[], BlockOptions::default());
        assert!(matches!(opened.err().map(|e| e.code), Some(Code::Io | Code::Corrupt)), "{op:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D25, file log. When the next segment cannot
/// be created, appends still succeed, into the current segment. The next
/// append after the fault passes begins the segment. A failed sync is
/// reported, and so is every later one, the fault passed, as a sync tried
/// again may succeed without what the failed one lost. The records stay
/// readable, and the log opened again syncs.
///
/// Regression test (R-TEST-7). The sync after a failed one was tried again,
/// and succeeded.
#[test]
fn a_log_survives_failed_rotations_and_syncs() {
    let scratch = Scratch::new("failures-log");
    let dir = scratch.path("log");
    let (fs, faults) = FaultyFs::with_faults();
    let log = FileLog::create(Arc::clone(&fs), &dir, crc32c(), small_segments()).unwrap();
    faults.inject(Rule::fail(Op::Open).on("segment-0000000001"));
    let positions: Vec<Lsn> = (0..20).map(|n| log.append(&[u8::try_from(n).unwrap(); 400]).unwrap()).collect();
    assert_eq!(log.counts().rotations, 0, "segment 1 could not be begun");
    faults.clear();
    log.append(b"after the fault").unwrap();
    assert_eq!(log.counts().rotations, 1, "the append began segment 1, then sealed segment 0");
    let next = log.append(b"in segment 1").unwrap();
    faults.inject(Rule::fail(Op::Sync).times(1));
    assert_eq!(log.sync(next).err().map(|e| e.code), Some(Code::Io));
    for at in [next, positions[0]] {
        let refused = log.sync(at).unwrap_err();
        assert_eq!(refused.code, Code::Io);
        assert!(refused.msg.contains("syncs nothing more"), "{refused}");
    }
    let read: Vec<_> = log.read_from(Lsn(0)).collect::<turborel::error::Result<_>>().unwrap();
    assert_eq!(read.len(), 22);
    drop(log);
    let (log, _) = FileLog::open(Arc::clone(&fs), &dir, &[crc32c()], &[], small_segments()).unwrap();
    let again = log.append(b"after reopening").unwrap();
    log.sync(again).unwrap();
}

/// Verifies: [DESIGN] RULES.md D25, D40, file log. A segment whose sync
/// fails as an append seals it begins the next. It fails every later sync
/// of the log, the fault passed, and is told to the log's sink once, as a
/// segment not synced. The records stay readable.
///
/// Regression test (R-TEST-7). The failed seal was told as a segment not
/// begun. The next sync sealed the segment again, its sync tried again,
/// and succeeded, claiming durable what the failed one may have lost.
#[test]
fn a_failed_seal_fails_every_later_sync() {
    let scratch = Scratch::new("failures-log-seal");
    let (fs, faults) = FaultyFs::with_faults();
    let kept = Kept::default();
    let log = FileLog::create(Arc::clone(&fs), &scratch.path("log"), crc32c(), small_segments()).unwrap().telling(Arc::new(kept.clone()));
    faults.inject(Rule::fail(Op::Sync).on("segment-0000000000").times(1));
    let positions: Vec<Lsn> = (0..20_u8).map(|n| log.append(&[n; 400]).unwrap()).collect();
    assert!(faults.injected() == 1 && log.counts().rotations > 1, "{:?}", log.counts());
    faults.clear();
    let told: Vec<String> = kept.taken().into_iter().map(|(_, e)| e).collect();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("could not sync segment 0") && !told[0].contains("could not begin"), "{told:?}");
    for at in [positions[0], positions[19]] {
        let refused = log.sync(at).unwrap_err();
        assert_eq!(refused.code, Code::Io);
        assert!(refused.msg.contains("syncs nothing more"), "{refused}");
    }
    assert!(kept.taken().is_empty(), "told once");
    let read: Vec<_> = log.read_from(Lsn(0)).collect::<turborel::error::Result<_>>().unwrap();
    assert_eq!(read.len(), 20);
}

/// Verifies: [DESIGN] RULES.md D25, D40. A sync of the log that fails as a
/// statement's append ends a segment, sealing it, stops the database. The
/// transaction's COMMIT fails (SQLCODE -915). The database takes no change,
/// the fault passed, until it is opened again. The failure is told as a
/// segment of the log not synced.
///
/// Regression test (R-TEST-7). The failed seal was told as a segment not
/// begun. The commit's sync sealed the segment again and succeeded,
/// acknowledging a commit over records the failed sync may have lost.
#[test]
fn a_failed_seal_stops_the_database() {
    let scratch = Scratch::new("failures-db-seal");
    let (fs, faults) = FaultyFs::with_faults();
    let db = Database::new();
    db.set_setting("LOG.SEGMENT_BYTES", &Value::Exact(Decimal::new(4096, 0))).unwrap();
    db.open_files(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, S CHARACTER(200))").unwrap();
    // The next segment is synced as it is made, then the full one as it is
    // sealed, and that one fails.
    faults.inject(Rule::fail(Op::Sync).on("log/segment-").after(1).times(1));
    let a = db.session("A");
    for k in 0..40_i32 {
        a.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
    }
    // Written, as a checkpoint writes them (RULES.md D470).
    db.write_held().unwrap();
    assert_eq!(faults.injected(), 1, "a seal failed");
    faults.clear();
    assert_eq!(a.commit().err().map(|e| e.code), Some(Code::InDoubt));
    assert_eq!(db.log_failure().map(|e| e.code), Some(Code::Io));
    let refused = a.run("INSERT INTO T VALUES (40, 'row 40')").unwrap_err();
    assert_eq!(refused.code, Code::Io);
    assert!(refused.msg.contains("opened again"), "{refused}");
    let told: Vec<String> = kept.taken().into_iter().map(|(_, e)| e).filter(|e| e.contains("Failed")).collect();
    assert!(told.iter().any(|e| e.contains("could not sync segment")), "{told:?}");
    assert!(!told.iter().any(|e| e.contains("could not begin")), "{told:?}");
}

/// Verifies: [DESIGN] RULES.md D25, D56, file log. A segment whose header
/// cannot be written is left half made. The next rotation removes it and
/// makes it again, so the log rotates once the fault passes, the segment
/// before growing past its size meanwhile. The failure is told to the
/// log's sink once, however many rotations fail, and again after one
/// succeeds.
///
/// Regression test (R-TEST-7). A half-made segment refused every rotation
/// after, as it existed, and the failure was never told.
#[test]
fn a_half_made_segment_is_made_again_and_told() {
    let scratch = Scratch::new("failures-half-made");
    let dir = scratch.path("log");
    let (fs, faults) = FaultyFs::with_faults();
    let kept = Kept::default();
    let log = FileLog::create(Arc::clone(&fs), &dir, crc32c(), small_segments()).unwrap().telling(Arc::new(kept.clone()));
    faults.inject(Rule::fail(Op::Write).on("segment-0000000001").times(3));
    for n in 0..20_u8 {
        log.append(&[n; 400]).unwrap();
    }
    assert_eq!((faults.injected(), log.counts().rotations), (3, 1), "made again past three faults");
    let told: Vec<String> = kept.taken().into_iter().map(|(_, e)| e).collect();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("could not begin a segment after segment 0"), "{told:?}");
    faults.inject(Rule::fail(Op::Open).on("segment-0000000002"));
    for n in 0..24_u8 {
        log.append(&[n; 400]).unwrap();
    }
    assert_eq!(kept.taken().len(), 1, "told again after a rotation succeeded");
    faults.clear();
    let read: Vec<_> = log.read_from(Lsn(0)).collect::<turborel::error::Result<_>>().unwrap();
    assert_eq!(read.len(), 44);
}

/// Verifies: [DESIGN] RULES.md D25, file log. A segment whose file cannot be
/// removed stays in the log, readable, and truncation reports SQLCODE -915.
/// Opening a log whose directory cannot be read fails the same way.
///
/// Regression test (R-TEST-7). Truncation dropped a segment from the log
/// before removing its file, so a failed removal lost its records to
/// readers.
#[test]
fn a_failed_truncation_keeps_the_segment() {
    let scratch = Scratch::new("failures-log-truncate");
    let dir = scratch.path("log");
    let (fs, faults) = FaultyFs::with_faults();
    let log = FileLog::create(Arc::clone(&fs), &dir, crc32c(), small_segments()).unwrap();
    let positions: Vec<Lsn> = (0..30).map(|n| log.append(&[u8::try_from(n).unwrap(); 400]).unwrap()).collect();
    log.sync(positions[29]).unwrap();
    faults.inject(Rule::fail(Op::Remove));
    assert_eq!(log.truncate_before(positions[29]).err().map(|e| e.code), Some(Code::Io));
    let read: Vec<_> = log.read_from(Lsn(0)).collect::<turborel::error::Result<_>>().unwrap();
    assert_eq!(read.len(), 30, "nothing lost");
    faults.clear();
    drop(log);
    faults.inject(Rule::fail(Op::ReadDir));
    assert_eq!(FileLog::open(Arc::clone(&fs), &dir, &[crc32c()], &[], small_segments()).err().map(|e| e.code), Some(Code::Io));
}

/// Copies the files of directory `from` into `to`, made anew.
fn copy_dir(from: &Path, to: &Path) {
    if to.exists() {
        std::fs::remove_dir_all(to).unwrap();
    }
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
    }
}

/// A log in `dir` of 22 records of 400 bytes, none of them zero, in
/// segments 0 to 2, synced; the paths of its segments.
fn three_segments(dir: &Path) -> Vec<std::path::PathBuf> {
    let log = FileLog::create(crate::common::os(), dir, crc32c(), small_segments()).unwrap();
    let last = (1..=22_u8).map(|n| log.append(&[n; 400]).unwrap()).last().unwrap();
    log.sync(last).unwrap();
    drop(log);
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    assert_eq!(files.len(), 3);
    files
}

/// Changes byte `at` of the file at `path`.
fn flip(path: &Path, at: usize) {
    let mut bytes = std::fs::read(path).unwrap();
    bytes[at] ^= 0x55;
    std::fs::write(path, bytes).unwrap();
}

/// Verifies: [DESIGN] RULES.md D25, D30, file log recovery. Opening a log
/// with a torn end to cut, whether segments after it are removed, a half
/// created one is, or valid blocks after a block's write cut short are cut,
/// reports SQLCODE -915 or -916 when any open, read, size, cut, sync,
/// removal or listing it makes fails, each in turn, and opens once none
/// does. A read taken again after it failed may open the log as a clean
/// open does.
#[test]
fn opening_a_torn_log_reports_each_failure() {
    let scratch = Scratch::new("failures-log-torn");
    let (fs, faults) = FaultyFs::with_faults();
    let frame = 412_usize;
    let torn = scratch.path("torn");
    let files = three_segments(&torn);
    let size = std::fs::metadata(&files[1]).unwrap().len();
    std::fs::OpenOptions::new().write(true).open(&files[1]).unwrap().set_len(size - 3).unwrap();
    let half = scratch.path("half");
    let files = three_segments(&half);
    std::fs::write(&files[2], b"TBBL").unwrap();
    flip(&files[1], usize::try_from(std::fs::metadata(&files[1]).unwrap().len()).unwrap() - frame + 9);
    let cut_short = scratch.path("cut-short");
    let files = three_segments(&cut_short);
    let mut bytes = std::fs::read(&files[2]).unwrap();
    let first = usize::try_from(turborel::disk::block::HEADER_LEN).unwrap();
    bytes[first + 8..first + frame].fill(0);
    std::fs::write(&files[2], bytes).unwrap();
    let work = scratch.path("work");
    let ops = [Op::Open, Op::Read, Op::Size, Op::SetSize, Op::Sync, Op::Remove, Op::ReadDir, Op::SyncDir];
    for template in [&torn, &half, &cut_short] {
        copy_dir(template, &work);
        let (_, clean) = FileLog::open(Arc::clone(&fs), &work, &[crc32c()], &[], small_segments()).unwrap();
        for op in ops {
            let passed = (0..400_usize).find(|&k| {
                copy_dir(template, &work);
                let before = faults.injected();
                faults.inject(Rule::fail(op).after(k).times(1));
                let opened = FileLog::open(Arc::clone(&fs), &work, &[crc32c()], &[], small_segments());
                faults.clear();
                if faults.injected() == before {
                    let (_, recovery) = opened.unwrap();
                    assert!(recovery.cut > 0, "{template:?}");
                    return true;
                }
                // A read that fails is taken again alone, so the open may
                // still succeed, finding what a clean open finds.
                match opened {
                    Ok((_, recovery)) => assert_eq!((op, recovery), (Op::Read, clean), "{template:?} {k}: a failure not reported"),
                    Err(e) => assert!(matches!(e.code, Code::Io | Code::Corrupt), "{op:?} {k}: {e}"),
                }
                false
            });
            assert!(passed.is_some(), "{template:?} {op:?}");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D30, buffer pool. A page that cannot be read
/// is reported and leaves the pool usable; when a flush fails, the page
/// stays dirty and the next flush writes it.
#[test]
fn buffer_pool_faults_leave_it_usable() {
    let scratch = Scratch::new("failures-buffer");
    let (fs, faults) = FaultyFs::with_faults();
    let pager = Arc::new(pager(&*fs, &scratch.path("p")));
    let pool = BufferPool::new(2, Box::new(Clock::new(2))).unwrap();
    let file = pool.add_pager(Arc::clone(&pager));
    pager.allocate(1);
    pager.write(PageId(0), b"on disk").unwrap();
    faults.inject(Rule::fail(Op::Read).times(1));
    assert_eq!(pool.read(file, 0).err().map(|e| e.code), Some(Code::Io));
    assert_eq!(&*pool.read(file, 0).unwrap(), b"on disk");
    pool.write(file, PageId(0)).unwrap().extend_from_slice(b", changed");
    faults.inject(Rule::fail(Op::Write).times(1));
    assert_eq!(pool.flush().err().map(|e| e.code), Some(Code::Io));
    pool.flush().unwrap();
    assert_eq!(read(&pager, 0).unwrap(), b"on disk, changed");
}
