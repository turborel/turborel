//! Unit tests of a page node's ranges kept in stores apart (RULES.md
//! R-TEST-1, D3762).

use turborel::backup::MemoryTarget;
use turborel::error::{Code, SqlError};

use super::*;

/// The space of range `range`, as its objects begin.
fn space(range: u64) -> String {
    space_name(&range_path(range))
}

/// What opens each store of `stores` by its location, and refuses any
/// other.
fn opener(stores: &[(&str, &Arc<dyn BackupTarget>)]) -> impl Fn(&str) -> Result<Arc<dyn BackupTarget>> + use<> {
    let stores: Vec<(String, Arc<dyn BackupTarget>)> = stores.iter().map(|(l, s)| ((*l).to_owned(), Arc::clone(s))).collect();
    move |location| {
        stores
            .iter()
            .find(|(l, _)| l == location)
            .map(|(_, s)| Arc::clone(s))
            .ok_or_else(|| SqlError::new(Code::Io, format!("no store {location}")))
    }
}

/// Stores over `default`, of location `memory:a`, keeping none apart yet.
fn over(default: &Arc<dyn BackupTarget>) -> RangeStores {
    RangeStores::new(Arc::clone(default), "memory:a")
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

/// The default store, `memory:a`, and the stores `memory:b` and
/// `memory:c` kept apart for range 2 and ranges 3 and 30, with one object
/// of each range written through the stores and a stray of range 1 in
/// range 2's store. It gives the stores, the three targets and the names
/// of the objects of ranges 1, 2 and 30.
struct Apart {
    stores: RangeStores,
    default: Arc<dyn BackupTarget>,
    two: Arc<dyn BackupTarget>,
    three: Arc<dyn BackupTarget>,
    one_name: String,
    two_name: String,
    thirty: String,
}

/// Makes the stores of `Apart`.
fn apart() -> Apart {
    let default: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:a"));
    let two: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:b"));
    let three: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:c"));
    let stores = over(&default);
    assert!(stores.retaken("2=memory:b; 3,30=memory:c", opener(&[("memory:b", &two), ("memory:c", &three)])).unwrap());
    let (one_name, two_name, thirty) = (format!("{}/m/1", space(1)), format!("{}/m/1", space(2)), format!("{}/m/1", space(30)));
    for (name, bytes) in [(&one_name, b"one".as_slice()), (&two_name, b"two"), (&thirty, b"thirty")] {
        put(&stores, name, bytes);
    }
    put(&*two, &format!("{}/m/9", space(1)), b"stray");
    Apart { stores, default, two, three, one_name, two_name, thirty }
}

/// Verifies: [EXTENSION] RULES.md D3762. Each range kept apart has every
/// object of its space in its own store, through uploads, reads and
/// sizes, and none in another, the rest in the default store. The store
/// of range 2 holds no object of range 1, so its credential reads none
/// (SQLCODE -910). A list within one range's space is that store's, and
/// one of no space lists every store's own objects, in order, an object a
/// store holds outside the ranges it keeps not among them.
#[test]
fn each_range_kept_apart_is_in_its_own_store_alone() {
    let Apart { stores, default, two, three, one_name, two_name, thirty } = apart();
    assert_eq!(default.list("").unwrap(), [one_name.as_str()]);
    assert_eq!(two.read(&two_name, 0, 9).unwrap(), b"two");
    assert_eq!(three.list("").unwrap(), [thirty.as_str()]);
    assert_eq!(two.read(&one_name, 0, 9).unwrap_err().code, Code::Api, "range 2's store reads no object of range 1");
    assert_eq!(stores.read(&thirty, 0, 9).unwrap(), b"thirty");
    assert_eq!(stores.size(&two_name).unwrap(), 3);
    assert_eq!(stores.list(&format!("{}/", space(2))).unwrap(), [two_name.as_str()]);
    let mut all = vec![one_name, two_name.clone(), thirty.clone()];
    all.sort_unstable();
    assert_eq!(stores.list("").unwrap(), all, "every store's own, the stray left out");
    assert_eq!(stores.list(&space(3)).unwrap(), [thirty.as_str()], "range 30's space begins as range 3's");
}

/// Verifies: [EXTENSION] RULES.md D3762. An upload to a range kept apart
/// abandoned leaves nothing in its store, and one ended is refused. The
/// range's seed is written to its store (RULES.md D3600). A removal
/// removes the object from the range's own store, and the stores
/// tell the default store's location and admit a copy.
#[test]
fn a_range_kept_apart_abandons_and_removes_in_its_own_store() {
    let Apart { stores, two, two_name, .. } = apart();
    let upload = stores.begin(&format!("{}/m/2", space(2))).unwrap();
    stores.write(upload, b"gone").unwrap();
    stores.abandon(upload).unwrap();
    assert_eq!(two.list(&format!("{}/m/2", space(2))).unwrap(), Vec::<String>::new());
    assert_eq!(stores.write(upload, b"x").unwrap_err().code, Code::Api, "an upload ended");
    let seed = format!("{}/m/1", space_name(&seeding_path(2)));
    put(&stores, &seed, b"seed");
    assert_eq!(two.read(&seed, 0, 9).unwrap(), b"seed", "range 2's seed is in its store");
    stores.remove(&seed).unwrap();
    stores.remove(&two_name).unwrap();
    assert_eq!(two.size(&two_name).unwrap_err().code, Code::Api);
    assert_eq!(stores.location(), "memory:a");
    stores.admits_copy().unwrap();
}

/// The default store, `memory:a`, and the known stores `memory:b` and
/// `memory:c`, with ranges 2 and 5 kept in `memory:b` and range 3 in
/// `memory:c` after range 4 was taken out of the first set. Range 2 holds
/// an object written through the stores, range 5 one written straight to
/// its store, and ranges 3 and 4 one each written once they were kept
/// anew. It gives the stores and the opener of the known stores.
fn retaken() -> (RangeStores, impl Fn(&str) -> Result<Arc<dyn BackupTarget>>) {
    let default: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:a"));
    let two: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:b"));
    let three: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:c"));
    let known = [("memory:b", &two), ("memory:c", &three)];
    let stores = over(&default);
    assert!(stores.retaken("2,4,5=memory:b", opener(&known)).unwrap(), "ranges 2, 4 and 5 are kept apart");
    put(&stores, &object(2), b"two");
    put(&*two, &object(5), b"five");
    assert!(stores.retaken("2,5=memory:b; 3=memory:c", opener(&known)).unwrap(), "ranges 3 and 4 are kept anew");
    put(&stores, &object(3), b"three");
    put(&stores, &object(4), b"four");
    assert_eq!(three.list("").unwrap(), [object(3)]);
    assert_eq!(default.list("").unwrap(), [object(4)]);
    (stores, opener(&known))
}

/// The first object of range `range`.
fn object(range: u64) -> String {
    format!("{}/m/1", space(range))
}

/// Verifies: [EXTENSION] RULES.md D3763. CLUSTER.RANGE_STORES taken
/// again keeps each range not yet placed where it then says: range 3,
/// named after range 2 was placed, is kept in its new store, and range 4,
/// taken out of a set before any object of it, in the default. A change
/// that would move range 2, placed, is refused whole with SQLCODE -910
/// naming the range and both stores, and so is one moving range 5, never
/// named here but holding objects in its store already, and one moving
/// range 7, which holds nothing but was named and so placed. Each refusal
/// leaves every range where it was, and a text refused changes nothing
/// and is not refused again.
#[test]
fn a_set_taken_again_keeps_each_range_not_yet_placed() {
    let (stores, known) = retaken();
    let moving = "3=memory:c; 2,5=memory:a2";
    let refused = stores.retaken(moving, &known).unwrap_err();
    assert_eq!(refused.code, Code::Api);
    assert!(refused.msg.contains("range 2 is kept in memory:b already") && refused.msg.contains("memory:a2"), "{}", refused.msg);
    assert!(!stores.retaken(moving, &known).unwrap(), "a text refused is not refused again");
    let five = stores.retaken("2=memory:b; 3=memory:c", &known).unwrap_err();
    assert!(five.msg.contains("range 5 is kept in memory:b already"), "{}", five.msg);
    put(&stores, &format!("{}/m/2", space(2)), b"two again");
    assert_eq!(stores.list(&format!("{}/", space(2))).unwrap().len(), 2, "range 2 stays in its store");
    assert_eq!(stores.read(&object(5), 0, 9).unwrap(), b"five");
    assert_eq!(stores.size(&object(7)).unwrap_err().code, Code::Api, "range 7 holds nothing, but is placed in the default");
    let seven = stores.retaken("2,5,7=memory:b; 3=memory:c", &known).unwrap_err();
    assert!(seven.msg.contains("range 7 is kept in memory:a already"), "{}", seven.msg);
}

/// Verifies: [EXTENSION] RULES.md D3763. A text held already changes
/// nothing and is not refused. A store that cannot be opened refuses the
/// change with SQLCODE -910, and a malformed text is refused as at a
/// start. An object's range is read from its space alone, the space a
/// range is seeded at its range's too (RULES.md D3600).
#[test]
fn a_set_taken_again_refuses_a_store_unopened_or_a_text_malformed() {
    let (stores, known) = retaken();
    assert_eq!(stores.retaken("2,5=memory:b; 3=memory:c; 6=memory:z", &known).unwrap_err().code, Code::Io);
    assert_eq!(stores.retaken("2,5=memory:b; 3=memory:c; 6", &known).unwrap_err().code, Code::Api);
    assert!(!stores.retaken("2,5=memory:b; 3=memory:c", &known).unwrap(), "the text held is that of the plan");
    assert_eq!(range_of(&object(30)), Some(30));
    let seeding = format!("{}/m/1", space_name(&seeding_path(30)));
    assert_eq!(range_of(&seeding), Some(30), "a range's seed is in its space");
    assert_eq!(range_of(&seeding.replace(".seeding", ".other")), None);
    assert_eq!(range_of(&format!("{}/x", space(1)).replace("range1", "range01")), None);
    assert_eq!(range_of("turborel/other"), None);
}

/// Verifies: [EXTENSION] RULES.md D3739. Two ranges are kept together
/// when both are in the default store or in one set's, placed or not, and
/// apart when their stores differ. Asking places neither, so a range not
/// yet placed still follows a change of the setting.
#[test]
fn ranges_are_together_only_in_one_store() {
    let Apart { stores, .. } = apart();
    assert!(stores.together(1, 9).unwrap(), "both in the default, range 9 not yet placed");
    assert!(stores.together(3, 30).unwrap(), "one set's store");
    assert!(!stores.together(1, 2).unwrap());
    assert!(!stores.together(2, 3).unwrap());
    assert!(!stores.together(9, 30).unwrap(), "range 9 apart from range 30's store");
    let (stores, known) = retaken();
    assert!(stores.together(4, 9).unwrap(), "range 4 placed in the default, range 9 not yet");
    assert!(stores.retaken("2,5=memory:b; 3,9=memory:c", &known).unwrap(), "range 9, never placed, moves");
    assert!(stores.together(3, 9).unwrap());
    assert!(!stores.together(4, 9).unwrap());
}
