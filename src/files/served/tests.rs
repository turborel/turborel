//! Unit tests of a service's files (RULES.md D3824).

use std::path::Path;
use std::sync::Arc;

use super::{ServedFiles, ServiceEnd};
use crate::disk::io::{FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::error::Code;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::log::{FileLog, FileLogOptions, Log};

/// The segments of the log kept in `dir` of `fs`.
fn segments(fs: &dyn FileSystem, dir: &Path) -> usize {
    fs.read_dir(dir).unwrap().iter().filter(|p| p.to_string_lossy().contains("segment-")).count()
}

/// Verifies: [DESIGN] RULES.md D3824. A log's segment fills, and the
/// service that writes it ends, or its changes stop, before the next
/// segment is begun, as an append outside the checkpoints' turn may meet
/// it. The next segment is not made through the service's files, and the
/// log goes on in the one it has. A spill file is still made, as queries go
/// on, and the log of the service after, through files of its own, begins
/// its segments. Regression test (R-TEST-7). Before, the file manager
/// shared by every service made the segment for the service ended.
#[test]
fn a_service_ended_makes_no_segment_of_its_log() {
    let disk: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let dir = Path::new("/d/log");
    let end = Arc::new(ServiceEnd::default());
    let served: Arc<dyn FileSystem> = Arc::new(ServedFiles::new(Arc::clone(&disk), Arc::clone(&end)));
    let options = FileLogOptions { segment_size: 4096, ..FileLogOptions::default() };
    let log = FileLog::create(Arc::clone(&served), dir, Arc::new(Crc::new(CRC32_ISCSI).unwrap()), options.clone()).unwrap();
    for n in 0..5_u8 {
        log.append(&[n; 400]).unwrap();
    }
    assert_eq!((log.counts().rotations, segments(&*disk, dir)), (0, 1), "the first segment not yet full");
    end.end();
    for n in 5..15_u8 {
        log.append(&[n; 400]).unwrap();
    }
    assert_eq!((log.counts().rotations, segments(&*disk, dir)), (0, 1), "no segment made past the end");
    let Err(refused) = served.open(&dir.join("segment-0000000009.log"), OpenMode::CreateNew) else { panic!("a segment made") };
    assert_eq!(refused.code, Code::Io, "{refused}");
    assert!(refused.msg.contains("is not made"), "{refused}");
    served.create_dir_all(Path::new("/d/tmp")).unwrap();
    served.open(Path::new("/d/tmp/1.spill"), OpenMode::CreateNew).unwrap();
    drop(log);
    let after: Arc<dyn FileSystem> = Arc::new(ServedFiles::new(Arc::clone(&disk), Arc::new(ServiceEnd::default())));
    let next = Path::new("/d/next");
    let next_log = FileLog::create(after, next, Arc::new(Crc::new(CRC32_ISCSI).unwrap()), options).unwrap();
    for n in 0..20_u8 {
        next_log.append(&[n; 400]).unwrap();
    }
    assert!(next_log.counts().rotations > 0 && segments(&*disk, next) > 1, "the service after begins its segments");
}
