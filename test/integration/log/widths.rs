//! The width of a file log's positions (RULES.md D1628). A position is a
//! segment's number above a block id, 32 bits each. The tests begin a log
//! at a segment near a limit rather than write the records before it, and
//! check that positions rise across the 2^24th segment, that the last
//! segment a position holds is filled and then refused cleanly, and that a
//! block file refuses an append past its limit.

use std::path::Path;

use turborel::disk::block::{BlockFile, BlockOptions, HEADER_LEN};
use turborel::disk::encoding::Pipeline;
use turborel::disk::io::OsFileSystem;
use turborel::error::Code;
use turborel::log::{FileLog, LAST_SEGMENT, Log, Lsn, OFFSET_BITS};

use crate::common::{Scratch, crc32c, os, small_segments};

/// The segment two before the 2^24th, where a position's segment bits once
/// ended.
const BEFORE_OLD_LAST: u64 = (1 << 24) - 2;

/// Records appended, of 500 bytes each, so segments of 4 KiB take five.
const RECORDS: u32 = 40;

/// Record `n`, its number 125 times over.
fn record(n: u32) -> Vec<u8> {
    n.to_le_bytes().repeat(125)
}

/// The log in `dir`, opened again.
fn reopen(dir: &Path) -> FileLog {
    FileLog::open(os(), dir, &[crc32c()], &[], small_segments()).unwrap().0
}

/// Verifies: [DESIGN] RULES.md D1628, a fixed defect. A log begun two
/// segments before the 2^24th gives positions that rise across it, and
/// reads each record back at its own, before and after it is opened again.
/// With 24 bits of segment, the 2^24th segment's positions lost their
/// segment bits and fell below the first's, so this failed without the fix.
#[test]
fn positions_rise_past_the_two_to_the_twenty_fourth_segment() {
    let scratch = Scratch::new("log-widths-rise");
    let dir = scratch.path("log");
    let log = FileLog::create_at(os(), &dir, (crc32c(), small_segments()), BEFORE_OLD_LAST).unwrap();
    let at: Vec<Lsn> = (0..RECORDS).map(|n| log.append(&record(n)).unwrap()).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "positions rise: {at:?}");
    assert!(at.last().unwrap().0 >> 32_u32 > 1 << 24, "past the 2^24th segment: {at:?}");
    let last = *at.last().unwrap();
    log.sync(last).unwrap();
    let read: Vec<(Lsn, Vec<u8>)> = log.read_from(Lsn(0)).map(Result::unwrap).collect();
    assert_eq!(read, at.iter().copied().zip((0..RECORDS).map(record)).collect::<Vec<_>>());
    drop(log);
    let reopened = reopen(&dir);
    assert_eq!(reopened.read_at(at[2]).unwrap(), Some(record(2)));
    assert_eq!(reopened.read_at(last).unwrap(), Some(record(RECORDS - 1)));
    assert!(reopened.append(&record(RECORDS)).unwrap() > last, "appends go on past the last");
}

/// Verifies: [DESIGN] RULES.md D1628. A log fills the last segment a
/// position holds, 2^32 - 1, to its size, and then refuses every record
/// with SQLCODE -915 rather than give a position that does not rise. It
/// begins no segment past it. What it took reads back, and opened again it
/// refuses records as before.
#[test]
fn the_last_segment_is_filled_and_then_records_are_refused() {
    let scratch = Scratch::new("log-widths-last");
    let dir = scratch.path("log");
    let log = FileLog::create_at(os(), &dir, (crc32c(), small_segments()), LAST_SEGMENT - 1).unwrap();
    let mut at = Vec::new();
    let refused = loop {
        match log.append(&record(u32::try_from(at.len()).unwrap())) {
            Ok(p) => at.push(p),
            Err(e) => break e,
        }
        assert!(at.len() < 100, "two segments of 4 KiB hold fewer");
    };
    assert_eq!(refused.code, Code::Io);
    assert!(refused.msg.contains("filled segment 4294967295"), "{}", refused.msg);
    assert!(at.windows(2).all(|w| w[0] < w[1]), "positions rise: {at:?}");
    assert_eq!(at.last().unwrap().0 >> OFFSET_BITS, LAST_SEGMENT, "the last segment was written");
    assert_eq!(log.append(&record(0)).err().map(|e| e.code), Some(Code::Io), "refused again");
    log.sync(*at.last().unwrap()).unwrap();
    drop(log);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no segment past the last");
    let reopened = reopen(&dir);
    assert_eq!(reopened.read_at(*at.last().unwrap()).unwrap(), Some(record(u32::try_from(at.len() - 1).unwrap())));
    assert_eq!(reopened.append(&record(0)).err().map(|e| e.code), Some(Code::Io), "refused after opening again");
}

/// Verifies: [DESIGN] RULES.md D1628. No log is made beginning past the
/// last segment, SQLCODE -915, and a directory holding a segment numbered
/// past it is refused as damage, SQLCODE -916, as no log wrote one.
#[test]
fn a_segment_past_the_last_is_refused() {
    let scratch = Scratch::new("log-widths-past");
    let made = FileLog::create_at(os(), &scratch.path("past"), (crc32c(), small_segments()), LAST_SEGMENT + 1);
    assert_eq!(made.err().map(|e| e.code), Some(Code::Io));
    let dir = scratch.path("log");
    drop(FileLog::create_at(os(), &dir, (crc32c(), small_segments()), LAST_SEGMENT).unwrap());
    std::fs::rename(dir.join("segment-4294967295.log"), dir.join("segment-4294967296.log")).unwrap();
    let opened = FileLog::open(os(), &dir, &[crc32c()], &[], small_segments());
    assert_eq!(opened.err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] RULES.md D1628. A block file of a limit takes blocks
/// that end at it, refuses one that would end past it with SQLCODE -915,
/// and goes on taking one that fits. A block file of no limit set takes
/// them all.
#[test]
fn a_block_file_refuses_an_append_past_its_limit() {
    let scratch = Scratch::new("log-widths-limit");
    let options = BlockOptions { limit: HEADER_LEN + 2 * 112, ..BlockOptions::default() };
    let file = BlockFile::create(&OsFileSystem, &scratch.path("limited"), crc32c(), Pipeline::none(), options).unwrap();
    file.append(&[1; 100]).unwrap();
    assert_eq!(file.append(&[2; 101]).err().map(|e| e.code), Some(Code::Io), "past the limit by a byte");
    file.append(&[3; 100]).unwrap();
    assert_eq!(file.end().0, options.limit, "it ends at the limit");
    assert_eq!(file.append(&[]).err().map(|e| e.code), Some(Code::Io), "full");
    let open = BlockFile::create(&OsFileSystem, &scratch.path("open"), crc32c(), Pipeline::none(), BlockOptions::default()).unwrap();
    open.append(&[4; 4096]).unwrap();
}
