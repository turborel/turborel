//! The operator's bounds of a database in a group of replicas (RULES.md
//! D1481, D1483). DATABASE.READ_ONLY is logged and replayed, so every
//! member holds it and a backup promoted still refuses changes. Each
//! member's STORAGE.MAX_BYTES is its own, as a node's disk is, and a
//! backup applies what its group commits whatever its own limit. Each
//! member tells the others its room, so the primary refuses a change a
//! member it sends its records to has no room for.

use std::sync::Arc;

use turborel::value::Value;
use turborel_test_support::database::{number, rows};
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::Replicas;

use crate::common::make_vr;
use crate::databases::calm_plan;

/// A group of three real databases in the simulator, its primary 0
/// holding APP.T with the row 1 committed and followed by its backups.
fn group() -> Replicas {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    assert_eq!(group.primary(), Some(0));
    let first = group.database(0).unwrap();
    first.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = first.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    group.moments(50).unwrap();
    group
}

/// The SQLSTATE an INSERT of `k` into T fails with on the database of
/// member `index`, none if it is committed.
fn insert(group: &Replicas, index: usize, k: u32) -> Option<String> {
    let Some(db) = group.database(index) else { panic!("member {index} has no database") };
    let s = db.session("APP");
    let done = s.run(&format!("INSERT INTO T VALUES ({k})")).and_then(|_| s.commit());
    let state = done.err().map(|e| e.sqlstate().to_string());
    assert!(s.rollback().is_ok(), "rolled back");
    state
}

/// Verifies: [DESIGN] RULES.md D1481, D1483, the switch replicated. Turned
/// on at the primary, it is ON at each backup, whose sessions see the
/// database take no change. The primary crashed, the backup promoted
/// still refuses a change with SQLSTATE 25006 and serves reads. Turned off
/// there, it takes the change, and every member holds what it holds.
#[test]
fn the_read_only_switch_holds_on_every_member_and_after_a_view_change() {
    let mut group = group();
    group.database(0).unwrap().set_setting("DATABASE.READ_ONLY", &Value::Char("ON".into())).unwrap();
    assert_eq!(insert(&group, 0, 2).as_deref(), Some("25006"));
    group.moments(50).unwrap();
    for index in [1, 2] {
        let backup = group.database(index).unwrap();
        assert_eq!(backup.setting("DATABASE.READ_ONLY").unwrap().to_string(), "ON", "member {index}");
    }
    group.crash(0).unwrap();
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let serving = group.database(primary).unwrap();
    assert!(!serving.session("APP").takes_changes(), "SERVER_READ_ONLY is YES");
    assert_eq!(insert(&group, primary, 2).as_deref(), Some("25006"));
    assert_eq!(rows(&serving.session("APP"), "SELECT K FROM T").unwrap(), ["1"]);
    serving.set_setting("DATABASE.READ_ONLY", &Value::Char("OFF".into())).unwrap();
    assert_eq!(insert(&group, primary, 2), None);
    group.moments(300).unwrap();
    assert_eq!(group.compare().unwrap().compared, 2);
    assert_eq!(rows(&group.database(0).unwrap().session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
}

/// Verifies: [DESIGN] RULES.md D1480, D1483, a backup's own limit. With
/// STORAGE.MAX_BYTES at 1 on both backups, set as the primary takes a
/// change before it has heard of them, each still applies what the primary
/// commits, as the group's log must be applied alike. The primary crashed,
/// the backup promoted refuses a change of its own with SQLSTATE 53100,
/// and takes it once the limits are given back and the members have told
/// their room again.
#[test]
fn a_backup_applies_past_its_own_limit_and_holds_it_once_promoted() {
    let mut group = group();
    for index in [1, 2] {
        group.database(index).unwrap().set_setting("STORAGE.MAX_BYTES", &number(1_i32)).unwrap();
    }
    assert_eq!(insert(&group, 0, 2), None);
    group.moments(50).unwrap();
    for index in [1, 2] {
        assert_eq!(rows(&group.database(index).unwrap().session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
    }
    group.crash(0).unwrap();
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    assert_eq!(insert(&group, primary, 3).as_deref(), Some("53100"));
    // A node's own value, so given back on each member before they are
    // compared with what the committed log makes.
    for index in [1, 2] {
        group.database(index).unwrap().reset_setting("STORAGE.MAX_BYTES").unwrap();
    }
    group.moments(50).unwrap();
    assert_eq!(insert(&group, primary, 3), None);
    group.moments(300).unwrap();
    assert_eq!(group.compare().unwrap().compared, 2);
}

/// Sets STORAGE.MAX_BYTES of member `index` to `max` and lets the group
/// run on, so its room is told.
fn limit(group: &mut Replicas, index: usize, max: i64) {
    group.database(index).unwrap().set_setting("STORAGE.MAX_BYTES", &number(max)).unwrap();
    group.moments(50).unwrap();
}

/// Verifies: [DESIGN] RULES.md D1482, D1483, the limit held across the
/// group. A backup whose STORAGE.MAX_BYTES leaves it no room has the
/// primary refuse a change with SQLSTATE 53100, before the backup's disk
/// fills, while the primary's reads go on. Its limit raised as it runs,
/// the primary takes changes again. Lowered once more and the backup
/// crashed, the primary judges it by the last room it told and still
/// refuses. The members up, the backup's limit given back if it started
/// again, hold alike what the group committed.
#[test]
fn a_backup_short_of_room_has_the_primary_refuse_until_its_limit_is_raised() {
    let mut group = group();
    limit(&mut group, 2, 1);
    assert_eq!(insert(&group, 0, 2).as_deref(), Some("53100"), "member 2 has no room");
    assert_eq!(rows(&group.database(0).unwrap().session("APP"), "SELECT K FROM T").unwrap(), ["1"], "reads go on");
    limit(&mut group, 2, 1_i64 << 40_i32);
    assert_eq!(insert(&group, 0, 2), None, "raised at run time");
    limit(&mut group, 2, 1);
    group.crash(2).unwrap();
    assert_eq!(insert(&group, 0, 3).as_deref(), Some("53100"), "judged by the last room told");
    group.moments(300).unwrap();
    if let Some(back) = group.database(2) {
        back.reset_setting("STORAGE.MAX_BYTES").unwrap();
        group.moments(50).unwrap();
    }
    assert!(group.compare().unwrap().compared >= 2);
    assert_eq!(rows(&group.database(1).unwrap().session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
}
