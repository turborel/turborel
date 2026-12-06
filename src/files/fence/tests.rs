//! Unit tests of the fence of the files a service ended in place left
//! open (RULES.md D3821).

use std::path::Path;
use std::sync::Arc;

use super::super::{FileKind, FileManager, Registry};
use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::error::Code;

/// Verifies: [DESIGN] RULES.md D3821. Once the files of a kind open now
/// are fenced, a file of that kind is written, grown and synced no more,
/// refused as an I/O error naming the decision, though it is read as
/// before. A file of another kind, and one of the kind opened after, are
/// changed as ever. Regression test (R-TEST-7). Before, a log of a service
/// ended in place wrote what it held over the log of the service after.
#[test]
fn files_open_as_a_service_ends_in_place_change_no_more() {
    let registry = Arc::new(Registry::default());
    let fs = FileManager::over(Arc::new(MemoryFileSystem::new()), Arc::clone(&registry));
    fs.create_dir_all(Path::new("/d/log")).unwrap();
    let old = fs.open(Path::new("/d/log/1"), OpenMode::CreateNew).unwrap();
    let other = fs.open(Path::new("/d/x"), OpenMode::CreateNew).unwrap();
    old.write_all_at(b"kept", 0).unwrap();
    registry.fence_open(|kind| kind == FileKind::Log);
    let refused = old.write_all_at(b"over", 0).unwrap_err();
    assert_eq!(refused.code, Code::Io, "{refused}");
    assert!(refused.msg.contains("opened again in place"), "{refused}");
    assert_eq!(old.set_size(64).err().map(|e| e.code), Some(Code::Io));
    assert_eq!(old.sync(Durability::Data).err().map(|e| e.code), Some(Code::Io));
    let mut back = [0_u8; 4];
    old.read_exact_at(&mut back, 0).unwrap();
    assert_eq!(&back, b"kept", "read as before");
    other.write_all_at(b"free", 0).unwrap();
    let new = fs.open(Path::new("/d/log/1"), OpenMode::ReadWrite).unwrap();
    new.write_all_at(b"anew", 0).unwrap();
    new.sync(Durability::Data).unwrap();
}
