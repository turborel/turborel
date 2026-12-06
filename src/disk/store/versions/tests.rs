//! Unit tests of what a store keeps of its checkpoints, by retention and
//! by the copies pinned to them.

use super::*;

/// The throughs `retained` keeps of checkpoints at 10, taken at
/// `taken`, and 20, the newest, with retention `retain` at time 100 and
/// the copies pinned to `pinned`.
fn kept_of(taken: i64, retain: i64, pinned: &[u64]) -> Vec<u64> {
    let mut kept =
        vec![Kept { through: 10, start: 5, seq: 2, wall: 0, taken }, Kept { through: 20, start: 15, seq: 3, wall: 100, taken: 100 }];
    let pins: Vec<Pin> = pinned.iter().map(|&through| Pin { copy: PathBuf::from("/c"), through }).collect();
    let (streams, image) = (Vec::new(), Vec::new());
    let checkpointed =
        Checkpointed { through: 20, start: 15, streams, wall: 100, highest_id: 0, highest_timestamp: 0, image, retain, now: 100 };
    retained(&mut kept, &pins, &checkpointed);
    kept.iter().map(|k| k.through).collect()
}

/// Verifies: [DESIGN] RULES.md D1541, D1542, R-TEST-8. A checkpoint is
/// kept while it is the newest, younger than the retention, or pinned,
/// shown to MC/DC. The newest, against the older of no condition. The
/// retention on, against off, its checkpoint young. Young, against
/// old, the retention on. Pinned, against not, the retention off.
#[test]
fn checkpoints_are_kept_while_newest_young_or_pinned() {
    assert_eq!(kept_of(0, 0, &[]), [20], "the newest alone");
    assert_eq!(kept_of(90, 50, &[]), [10, 20], "young, the retention on");
    assert_eq!(kept_of(90, 0, &[]), [20], "young, the retention off");
    assert_eq!(kept_of(10, 50, &[]), [20], "old, the retention on");
    assert_eq!(kept_of(0, 0, &[10]), [10, 20], "pinned");
}

/// Verifies: [DESIGN] RULES.md D1539. A copy's directory lies apart
/// from its parent's, neither within the other.
#[test]
fn a_copy_lies_apart_from_its_parent() {
    assert!(apart(Path::new("/s/main"), Path::new("/s/copy")));
    assert!(!apart(Path::new("/s/main"), Path::new("/s/main/copy")));
    assert!(!apart(Path::new("/s/main/x"), Path::new("/s/main")));
}
