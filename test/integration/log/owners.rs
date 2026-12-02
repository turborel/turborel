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

/// Where a header's fields, the same in both layouts, end, and where the
/// encodings, the key's name and the digest begin in this layout: of a
/// block file, then of a pager file.
const BLOCK_FIELDS: (usize, usize) = (16, 56);
const PAGER_FIELDS: (usize, usize) = (24, 40);
/// The bytes of the encodings' field and the key name's field.
const ENCODINGS_AND_KEY: usize = 20 + 65;

/// Writes the header of the file at `path` again as the earlier layout
/// wrote it, the fields `(kept, moved)` names its own ahead of its
/// encodings, its digest by the file's hash function right after.
fn as_earlier(path: &Path, (kept, moved): (usize, usize)) {
    let mut bytes = std::fs::read(path).unwrap();
    let id = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    let hash = turborel::hash::builtin().into_iter().find(|h| h.id().0 == id).unwrap();
    let mut header = bytes[..kept].to_vec();
    header.extend_from_slice(&bytes[moved..moved + ENCODINGS_AND_KEY]);
    let digest = hash.hash(&header);
    header.extend_from_slice(digest.as_bytes());
    bytes[..moved + ENCODINGS_AND_KEY + 64].fill(0);
    bytes[..header.len()].copy_from_slice(&header);
    std::fs::write(path, bytes).unwrap();
}

/// Verifies: [DESIGN] RULES.md D1645. A database whose files were written
/// before the version-1 formats were settled, their headers in the earlier
/// layout, is refused as it opens with SQLCODE -916, naming its catalog's
/// file and saying it was made before the formats were settled, not that
/// it is damaged. Its files are left as they were, and opening it again is
/// refused the same way.
#[test]
fn a_database_of_the_earlier_formats_is_refused_as_made_before() {
    if crate::database::test_store().is_some() {
        return;
    }
    let scratch = Scratch::new("owners-earlier");
    let dir = scratch.path("db");
    database_at(&dir, 1);
    let mut files_of = vec![dir.join("data")];
    as_earlier(&dir.join("data"), PAGER_FIELDS);
    for path in std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).chain(segments(&dir)) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("catalog.") || name.starts_with("segment") || path.parent() == Some(&dir.join("log")) {
            as_earlier(&path, BLOCK_FIELDS);
            files_of.push(path);
        }
    }
    let before: Vec<Vec<u8>> = files_of.iter().map(|p| std::fs::read(p).unwrap()).collect();
    for _ in 0..2 {
        let db = Database::new();
        let refused = db.open_files(&files(), &dir, &OpenOptions::default()).err().unwrap();
        assert_eq!(refused.code, Code::Corrupt);
        assert!(
            refused.msg.contains("catalog.") && refused.msg.contains("made before the version-1 formats were settled"),
            "{}",
            refused.msg
        );
        assert!(db.session("A").run("SELECT K FROM A.T").is_err(), "nothing of it is open");
    }
    let after: Vec<Vec<u8>> = files_of.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert!(before == after, "its files are left as they were");
}

/// Verifies: [DESIGN] RULES.md D1641, D57. A following database that
/// installs another database's export keeps its own id, as the journal in
/// its `log/` is its own and kept. It opens again after the export, and
/// after it is closed, with the exporter's rows, its log's segments naming
/// it as before.
/// Regression test (R-TEST-7). The image installed named the exporter, so
/// the follower refused its own log's segments as it opened again.
#[test]
fn a_follower_keeps_its_id_through_an_export() {
    use turborel::db::Standby;
    if crate::database::test_store().is_some() {
        return;
    }
    let scratch = Scratch::new("owners-export");
    let (source_dir, follower_dir) = (scratch.path("source"), scratch.path("follower"));
    let source = Database::new();
    source.open_files(&files(), &source_dir, &OpenOptions::default()).unwrap();
    source.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = source.session("A");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    drop(s);
    source.checkpoint().unwrap();
    let export = source.export().unwrap();
    let follower = Database::new();
    follower.open_following(&files(), &follower_dir, &OpenOptions::default()).unwrap();
    let own = std::fs::read(&segments(&follower_dir)[0]).unwrap()[OWNER_AT..OWNER_AT + OWNER_BYTES].to_vec();
    Standby::import(&follower, export).unwrap();
    assert_eq!(count(&follower.session("A"), "SELECT K FROM T"), 1, "the exporter's rows");
    follower.close().unwrap();
    let again = Database::new();
    again.open_following(&files(), &follower_dir, &OpenOptions::default()).unwrap();
    assert_eq!(count(&again.session("A"), "SELECT K FROM T"), 1);
    assert_eq!(std::fs::read(&segments(&follower_dir)[0]).unwrap()[OWNER_AT..OWNER_AT + OWNER_BYTES], own[..]);
    again.close().unwrap();
    source.close().unwrap();
}
