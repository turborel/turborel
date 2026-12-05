//! Unit tests of a page node's ranges kept in stores apart (RULES.md
//! R-TEST-1, D3762).

use turborel::backup::MemoryTarget;
use turborel::error::Code;

use super::*;

/// The space of range `range`, as its objects begin.
fn space(range: u64) -> String {
    space_name(&range_path(range))
}

/// Writes object `name` holding `bytes` to `target`.
fn put(target: &dyn BackupTarget, name: &str, bytes: &[u8]) {
    let upload = target.begin(name).unwrap();
    target.write(upload, bytes).unwrap();
    target.finish(upload).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3762. CLUSTER.RANGE_STORES names sets
/// of ranges each with its store, spaces and empty sets passed over. A
/// set with no `=`, no store or no range, a range not a number from 1 or
/// named twice, and a location named twice or the same as CLUSTER.STORE's
/// are refused with SQLCODE -910.
#[test]
fn range_stores_name_sets_each_in_a_store_of_its_own() {
    assert_eq!(sets("", "dir:/a").unwrap(), Vec::<(Vec<u64>, String)>::new());
    let named = sets(" 1, 2 = dir:/b ; ;3=dir:/c", "dir:/a").unwrap();
    assert_eq!(named, [(vec![1, 2], "dir:/b".to_owned()), (vec![3], "dir:/c".to_owned())]);
    for wrong in
        ["1", "1=", "=dir:/b", " , =dir:/b", "0=dir:/b", "x=dir:/b", "1,1=dir:/b", "1=dir:/b;1=dir:/c", "1=dir:/b;2=dir:/b", "1=dir:/a"]
    {
        let refused = sets(wrong, "dir:/a").unwrap_err();
        assert_eq!(refused.code, Code::Api, "{wrong}: {refused}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3762. Each range kept apart has every
/// object of its space in its own store, through uploads, reads, sizes and
/// removals, and none in another, the rest in the default store. The
/// store of range 2 holds no object of range 1, so its credential reads
/// none (SQLCODE -910). A list within one range's space is that store's,
/// and one of no space lists every store's own objects, in order, an
/// object a store holds outside the ranges it keeps not among them. An
/// upload abandoned leaves nothing, and one not begun is refused.
#[test]
fn each_range_kept_apart_is_in_its_own_store_alone() {
    let default: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:a"));
    let two: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:b"));
    let three: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:c"));
    let stores = RangeStores::new(Arc::clone(&default), vec![(vec![2], Arc::clone(&two)), (vec![3, 30], Arc::clone(&three))]);
    let (one_name, two_name, thirty) = (format!("{}/m/1", space(1)), format!("{}/m/1", space(2)), format!("{}/m/1", space(30)));
    for (name, bytes) in [(&one_name, b"one".as_slice()), (&two_name, b"two"), (&thirty, b"thirty")] {
        put(&stores, name, bytes);
    }
    put(&*two, &format!("{}/m/9", space(1)), b"stray");
    assert_eq!(default.list("").unwrap(), [one_name.as_str()]);
    assert_eq!(two.read(&two_name, 0, 9).unwrap(), b"two");
    assert_eq!(three.list("").unwrap(), [thirty.as_str()]);
    assert_eq!(two.read(&one_name, 0, 9).unwrap_err().code, Code::Api, "range 2's store reads no object of range 1");
    assert_eq!(stores.read(&thirty, 0, 9).unwrap(), b"thirty");
    assert_eq!(stores.size(&two_name).unwrap(), 3);
    assert_eq!(stores.list(&format!("{}/", space(2))).unwrap(), [two_name.as_str()]);
    let mut all = vec![one_name.clone(), two_name.clone(), thirty.clone()];
    all.sort_unstable();
    assert_eq!(stores.list("").unwrap(), all, "every store's own, the stray left out");
    assert_eq!(stores.list(&space(3)).unwrap(), [thirty.as_str()], "range 30's space begins as range 3's");

    let upload = stores.begin(&format!("{}/m/2", space(2))).unwrap();
    stores.write(upload, b"gone").unwrap();
    stores.abandon(upload).unwrap();
    assert_eq!(two.list(&format!("{}/m/2", space(2))).unwrap(), Vec::<String>::new());
    assert_eq!(stores.write(upload, b"x").unwrap_err().code, Code::Api, "an upload ended");
    stores.remove(&two_name).unwrap();
    assert_eq!(two.size(&two_name).unwrap_err().code, Code::Api);
    assert_eq!(stores.location(), "memory:a");
    stores.admits_copy().unwrap();
}
