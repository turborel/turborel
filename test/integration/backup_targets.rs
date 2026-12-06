//! The contract of a backup target (RULES.md D166, `src/backup/target.rs`),
//! checked for every built-in one. An object exists once its upload is
//! finished, and never before. It is never replaced, is read in ranges,
//! is listed by prefix, sorted, without uploads, and is removed, or not
//! there. Names are checked. A database opens targets by their
//! locations' schemes, a provider registered among them. Two targets
//! over one directory upload one name each.

use std::sync::Arc;

use turborel::backup::{BackupTarget, DirectoryTarget, MemoryTarget, TargetProvider};
use turborel::db::Database;
use turborel::error::{Code, Result};

use crate::common::Scratch;

/// Checks the contract on `target`, empty.
fn keeps_the_contract(target: &dyn BackupTarget) {
    let upload = target.begin("a/b").unwrap();
    target.write(upload, b"hello ").unwrap();
    target.write(upload, b"world").unwrap();
    assert_eq!(target.list("").unwrap(), Vec::<String>::new(), "no object before its upload is finished");
    assert_eq!(target.read("a/b", 0, 10).unwrap_err().code, Code::Api);
    target.finish(upload).unwrap();
    assert_eq!(target.read("a/b", 0, 5).unwrap(), b"hello");
    assert_eq!(target.read("a/b", 6, 100).unwrap(), b"world");
    assert_eq!(target.read("a/b", 11, 100).unwrap(), Vec::<u8>::new());
    assert_eq!(target.read("a/b", 50, 100).unwrap(), Vec::<u8>::new());
    let again = target.begin("a/b").unwrap();
    target.write(again, b"other").unwrap();
    assert_eq!(target.finish(again).unwrap_err().code, Code::Api, "never replaced");
    assert_eq!(target.read("a/b", 0, 100).unwrap(), b"hello world");
    let dropped = target.begin("a/c").unwrap();
    target.write(dropped, b"x").unwrap();
    target.abandon(dropped).unwrap();
    for name in ["a/a", "b", "a/d/e"] {
        let u = target.begin(name).unwrap();
        target.finish(u).unwrap();
    }
    assert_eq!(target.list("a/").unwrap(), ["a/a", "a/b", "a/d/e"]);
    assert_eq!(target.list("").unwrap(), ["a/a", "a/b", "a/d/e", "b"]);
    target.remove("a/b").unwrap();
    target.remove("a/b").unwrap();
    assert_eq!(target.list("a/").unwrap(), ["a/a", "a/d/e"]);
    for bad in ["", "a//b", "../x", "a/./b", "a b", "/a", "a.upload-1", "a/b.upload-c/d"] {
        assert_eq!(target.begin(bad).unwrap_err().code, Code::Api, "{bad:?}");
    }
    assert_eq!(target.write(9_999, b"x").unwrap_err().code, Code::Api);
    assert_eq!(target.finish(9_999).unwrap_err().code, Code::Api);
}

/// Verifies: [EXTENSION] RULES.md D166. The built-in directory target keeps
/// the contract, and holds no upload's file once it is finished or
/// abandoned. A name holding `.upload-` is refused. It was once taken, and
/// its object then hidden from the listing, which leaves upload files out.
#[test]
fn a_directory_target_keeps_the_contract() {
    let scratch = Scratch::new("target-dir");
    let target = DirectoryTarget::new("dir:t", &scratch.path("t")).unwrap();
    keeps_the_contract(&target);
    let left: Vec<String> = walk(&scratch.path("t")).into_iter().filter(|n| n.contains("upload")).collect();
    assert_eq!(left, Vec::<String>::new());
}

/// Verifies: [EXTENSION] RULES.md D166, an object of a directory target is
/// never replaced. Two uploads of one name are both begun before either
/// finishes. The first to finish makes the object. The second is refused
/// (SQLCODE -910) and leaves the first's bytes and no file of its own. The
/// target links an upload into place, which fails if the object exists,
/// where it once checked and then renamed, which a second upload finishing
/// between the two steps could replace.
#[test]
fn a_directory_object_is_never_replaced_by_a_second_upload() {
    let scratch = Scratch::new("target-dir-twice");
    let target = DirectoryTarget::new("dir:t", &scratch.path("t")).unwrap();
    let (first, second) = (target.begin("a/b").unwrap(), target.begin("a/b").unwrap());
    target.write(first, b"first").unwrap();
    target.write(second, b"second").unwrap();
    target.finish(first).unwrap();
    assert_eq!(target.finish(second).unwrap_err().code, Code::Api);
    assert_eq!(target.read("a/b", 0, 100).unwrap(), b"first");
    assert_eq!(walk(&scratch.path("t")), ["b"]);
}

/// Verifies: [EXTENSION] RULES.md D1592, D166. Two directory targets over
/// one directory in one process, as two restores at once open, each
/// begin an upload of one name. Both begin, the second's upload file
/// another than the first's, and the first to finish makes the object.
///
/// Regression test (R-TEST-7). Each target numbered its uploads from 0,
/// so the second's upload file was the first's, and its beginning failed.
#[test]
fn two_directory_targets_over_one_directory_upload_one_name() {
    let scratch = Scratch::new("target-dir-two");
    let one = DirectoryTarget::new("dir:t", &scratch.path("t")).unwrap();
    let two = DirectoryTarget::new("dir:t", &scratch.path("t")).unwrap();
    let (first, second) = (one.begin("a/b").unwrap(), two.begin("a/b").unwrap());
    one.write(first, b"first").unwrap();
    two.write(second, b"second").unwrap();
    one.finish(first).unwrap();
    assert_eq!(two.finish(second).unwrap_err().code, Code::Api);
    assert_eq!(one.read("a/b", 0, 100).unwrap(), b"first");
    assert_eq!(walk(&scratch.path("t")), ["b"]);
}

/// Verifies: [EXTENSION] RULES.md D4090. A directory target removes the
/// directories under a name's parts that hold no object, the deepest
/// first and the parts' own among them, once their objects are removed.
/// A directory still holding an object is kept with the object, and a
/// name with nothing under it is let be. A name that is no object name is
/// refused (SQLCODE -910).
///
/// Regression test (R-TEST-7). A range a page node dropped left its
/// directories in a `dir:` store, empty.
#[test]
fn a_directory_target_removes_the_directories_left_empty() {
    let scratch = Scratch::new("target-dir-emptied");
    let root = scratch.path("t");
    let target = DirectoryTarget::new("dir:t", &root).unwrap();
    for name in ["s/x/1", "s/x/y/2", "s/z/3", "t/4", "s2/5"] {
        let u = target.begin(name).unwrap();
        target.finish(u).unwrap();
    }
    for name in ["s/x/1", "s/x/y/2"] {
        target.remove(name).unwrap();
    }
    target.remove_emptied("s").unwrap();
    assert!(!root.join("s").join("x").exists(), "its directories emptied are removed");
    assert!(root.join("s").join("z").exists(), "one holding an object is kept");
    target.remove("s/z/3").unwrap();
    target.remove_emptied("s").unwrap();
    assert!(!root.join("s").exists(), "the parts' own directory once empty");
    assert!(root.join("t").exists() && root.join("s2").exists(), "and no other");
    target.remove_emptied("s").unwrap();
    target.remove_emptied("none/here").unwrap();
    assert_eq!(target.list("").unwrap(), ["s2/5", "t/4"]);
    assert_eq!(target.remove_emptied("../t").unwrap_err().code, Code::Api);
    assert_eq!(target.remove_emptied("").unwrap_err().code, Code::Api);
    assert!(root.exists(), "the target's own directory stays");
}

/// The files under `dir`, by their names.
fn walk(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .flat_map(|e| {
            let path = e.unwrap().path();
            if path.is_dir() { walk(&path) } else { vec![path.file_name().unwrap().to_string_lossy().into_owned()] }
        })
        .collect()
}

/// Verifies: [EXTENSION] RULES.md D166. The built-in memory target keeps the
/// contract.
#[test]
fn a_memory_target_keeps_the_contract() {
    keeps_the_contract(&MemoryTarget::new("memory:t"));
}

/// A provider of the scheme "test", each location a memory target.
struct Provider;

impl TargetProvider for Provider {
    fn scheme(&self) -> &'static str {
        "test"
    }
    fn open(&self, location: &str) -> Result<Arc<dyn BackupTarget>> {
        Ok(Arc::new(MemoryTarget::new(location)))
    }
}

/// Verifies: [EXTENSION] RULES.md D166. A database opens a location of no
/// scheme, or of `dir:`, as a directory; `memory:` as one store for the
/// database's life; a registered provider's scheme through it; and refuses
/// a scheme no provider has, or an empty location.
#[test]
fn a_database_opens_targets_by_scheme() {
    let scratch = Scratch::new("target-schemes");
    let db = Database::new();
    let plain = db.open_target(&scratch.path("plain").display().to_string()).unwrap();
    let u = plain.begin("x").unwrap();
    plain.finish(u).unwrap();
    assert!(scratch.path("plain").join("x").exists());
    let memory = db.open_target("memory:m").unwrap();
    let u = memory.begin("y").unwrap();
    memory.finish(u).unwrap();
    assert_eq!(db.open_target("memory:m").unwrap().list("").unwrap(), ["y"], "the same store");
    assert_eq!(db.open_target("test:z").err().map(|e| e.code), Some(Code::Api));
    db.register_target_provider(Arc::new(Provider)).unwrap();
    assert_eq!(db.open_target("test:z").unwrap().location(), "test:z");
    assert_eq!(db.open_target(" ").err().map(|e| e.code), Some(Code::Api));
}
