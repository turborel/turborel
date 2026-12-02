//! What a file declares of itself (RULES.md D1640, D1641). A block file
//! requiring a feature this release does not know is refused, one using an
//! optional feature is read. A database's log refuses a segment of another
//! database, and keeps naming its own through a crash.

use std::path::Path;

use turborel::db::{Database, OpenOptions, Opened};
use turborel::disk::block::{BlockFile, BlockOptions, DATABASE_ID_BYTES, Owner};
use turborel::disk::encoding::Pipeline;
use turborel::disk::features::Features;
use turborel::disk::io::OsFileSystem;
use turborel::error::{Code, Result};

use crate::common::{Scratch, count, crc32c, files};
use crate::faults::{FaultyFs, Op, Rule};

/// Where a block file's header keeps its owner, past its magic, version,
/// hash and two feature sets.
const OWNER_AT: usize = 32;
/// The bytes of an owner, its stream then its database's id.
const OWNER_BYTES: usize = 8 + DATABASE_ID_BYTES;

fn made(path: &Path, options: BlockOptions) {
    drop(BlockFile::create(&OsFileSystem, path, crc32c(), Pipeline::none(), options).unwrap());
}

fn opened(path: &Path, owner: Option<Owner>) -> Result<BlockFile> {
    BlockFile::open(&OsFileSystem, path, &[crc32c()], &[], BlockOptions { owner, ..BlockOptions::default() }).map(|(file, _)| file)
}

/// Verifies: [DESIGN] RULES.md D1640. A block file whose header requires
/// a feature bit this release does not know is refused as it is opened,
/// with SQLCODE -916 naming the file and the bit. One whose bit is in its
/// optional set opens and reads. MC/DC of the check, the bit required
/// against the bit optional.
#[test]
fn a_block_file_of_an_unknown_required_feature_is_refused() {
    let scratch = Scratch::new("owners-features");
    let (required, optional) = (scratch.path("required"), scratch.path("optional"));
    made(&required, BlockOptions { features: Features { requires: 1 << 20, optional: 0 }, ..BlockOptions::default() });
    made(&optional, BlockOptions { features: Features { requires: 0, optional: 1 << 20 }, ..BlockOptions::default() });
    let refused = opened(&required, None).err().unwrap();
    assert_eq!(refused.code, Code::Corrupt);
    assert!(refused.msg.contains(&required.display().to_string()) && refused.msg.contains("bit 20"), "{}", refused.msg);
    let file = opened(&optional, None).unwrap();
    file.append(b"read").unwrap();
}

/// Verifies: [DESIGN] RULES.md D1641. A block file made for an owner
/// names it in its header. Opened for that owner it opens, opened for
/// another stream or another database it is refused with SQLCODE -916
/// naming the file and both owners, and opened for no owner it is not
/// checked.
#[test]
fn a_block_file_opens_only_for_its_owner() {
    let scratch = Scratch::new("owners-blocks");
    let path = scratch.path("segment");
    let ours = Owner::log_of([7; DATABASE_ID_BYTES]);
    made(&path, BlockOptions { owner: Some(ours), ..BlockOptions::default() });
    assert_eq!(&std::fs::read(&path).unwrap()[OWNER_AT..OWNER_AT + OWNER_BYTES], ours.to_bytes());
    opened(&path, Some(ours)).unwrap();
    opened(&path, None).unwrap();
    for other in [Owner { stream: 1, ..ours }, Owner::log_of([8; DATABASE_ID_BYTES])] {
        let refused = opened(&path, Some(other)).err().unwrap();
        assert_eq!(refused.code, Code::Corrupt, "{other}");
        assert!(refused.msg.contains("segment") && refused.msg.contains(&ours.to_string()), "{}", refused.msg);
    }
}

/// A database of one table at `dir`, a row committed, closed.
fn database_at(dir: &Path, row: i64) {
    let db = Database::new();
    db.open_files(&files(), dir, &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("A");
    s.run(&format!("INSERT INTO T VALUES ({row})")).unwrap();
    s.commit().unwrap();
    db.close().unwrap();
}

/// The segments of the log at `dir`, in order.
fn segments(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut all: Vec<_> = std::fs::read_dir(dir.join("log")).unwrap().map(|e| e.unwrap().path()).collect();
    all.sort();
    all
}

/// Verifies: [DESIGN] RULES.md D1641. Each database is given an id of its
/// own as it is made, which its log's segments name. A database whose log
/// holds the segments of another, copied in, is refused as it opens, with
/// SQLCODE -916 naming the segment, instead of replaying the other's
/// records as its own.
/// Regression test (R-TEST-7). A segment copied in from another database
/// was read as the database's own.
#[test]
fn a_segment_of_another_database_is_refused() {
    // A store keeps a database's log as one object, not as segments.
    if crate::database::test_store().is_some() {
        return;
    }
    let scratch = Scratch::new("owners-copied");
    let (ours, theirs) = (scratch.path("ours"), scratch.path("theirs"));
    database_at(&ours, 1);
    database_at(&theirs, 2);
    let owner = |path: &Path| std::fs::read(path).unwrap()[OWNER_AT..OWNER_AT + OWNER_BYTES].to_vec();
    let (our_segments, their_segments) = (segments(&ours), segments(&theirs));
    assert_ne!(owner(&our_segments[0]), owner(&their_segments[0]), "each database has an id of its own");
    for segment in &our_segments {
        std::fs::remove_file(segment).unwrap();
    }
    for segment in &their_segments {
        std::fs::copy(segment, ours.join("log").join(segment.file_name().unwrap())).unwrap();
    }
    let refused = Database::new().open_files(&files(), &ours, &OpenOptions::default()).err().map(|e| (e.code, e.msg));
    let (code, msg) = refused.expect("a log of another database is refused");
    assert_eq!(code, Code::Corrupt);
    assert!(msg.contains("is a segment of") && msg.contains("segment"), "{msg}");
}

/// Verifies: [DESIGN] RULES.md D1641. A database that crashed as its
/// log's sync failed, its unsynced writes lost, is recovered from a log
/// still naming it, its segments' owner as it was, and the committed row
/// is kept.
#[test]
fn a_crashed_database_recovers_its_own_log() {
    if crate::database::test_store().is_some() {
        return;
    }
    let scratch = Scratch::new("owners-crash");
    let dir = scratch.path("db");
    let (fs, faults) = FaultyFs::with_faults();
    let db = Database::new();
    db.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    let segment = crate::log_sync::last_segment(&dir);
    let before = std::fs::read(&segment).unwrap()[OWNER_AT..OWNER_AT + OWNER_BYTES].to_vec();
    assert_ne!(before, vec![0; OWNER_BYTES], "the database's log names it");
    s.run("INSERT INTO T VALUES (2)").unwrap();
    faults.inject(Rule::fail(Op::Sync).on("/log/"));
    assert!(s.commit().is_err());
    faults.clear();
    drop((s, db));
    faults.cut_to_synced(&segment);
    let again = Database::new();
    let opened = again.open_files(&files(), &dir, &OpenOptions::default()).unwrap();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(count(&again.session("A"), "SELECT K FROM T"), 1);
    assert_eq!(std::fs::read(&segment).unwrap()[OWNER_AT..OWNER_AT + OWNER_BYTES], before[..]);
    again.close().unwrap();
    assert!(matches!(Database::new().open_files(&files(), &dir, &OpenOptions::default()).unwrap(), Opened::Reopened));
}
