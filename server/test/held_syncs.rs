//! A replica group whose primary's disk holds its syncs past a view
//! timeout while the primary writes (RULES.md D1635). The primary's journal
//! is made durable on a job of its own, so its heartbeats go on while the
//! sync waits, and the group keeps its view.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel_test_support::database::rows;
use turborel_test_support::held::HeldSyncs;

use crate::replication::eventually;
use crate::spread::group::Group;

/// How long the primary's syncs are held, three view timeouts of the
/// group's 10 ticks of 50 ms.
const HELD: Duration = Duration::from_millis(1_500);

/// Verifies: [DESIGN] RULES.md D1635, D1620, D1624 [VRR §4.2]. A group of
/// three whose primary's disk holds every sync for three view timeouts,
/// while the primary inserts rows and commits, keeps its view. The commit
/// waited for a sync held, ends once the disk lets it go, and every member
/// holds the rows. Regression test (R-TEST-7). The primary's driver waited
/// for its journal's sync on the thread taking its ticks, so it sent no
/// heartbeat while its disk was slow, and both backups started a view
/// change and deposed a healthy primary.
#[test]
fn a_primary_whose_disk_holds_its_syncs_keeps_its_view() {
    let held: Vec<Arc<HeldSyncs>> = (0..3).map(|_| Arc::new(HeldSyncs::over(Arc::new(OsFileSystem)))).collect();
    let mut disks: Vec<Arc<dyn FileSystem>> = Vec::new();
    for disk in &held {
        let shared: Arc<HeldSyncs> = Arc::clone(disk);
        disks.push(shared);
    }
    let group = Group::on_disks("held-syncs", disks);
    group.on_primary(|db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            Group::user(db, "OWNER")?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").map(drop).map_err(|e| e.code)
    });
    let primary = group.primary();
    let view = group.nodes[primary].serving();
    let disk = Arc::clone(&held[primary]);
    disk.hold(true);
    let letting = thread::spawn(move || {
        thread::sleep(HELD);
        disk.hold(false);
    });
    let s = group.nodes[primary].db.session("Y");
    let values: Vec<String> = (0..500).map(|k| format!("({k})")).collect();
    let wrote = s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).and_then(|_| s.commit()).map_err(|e| e.code);
    letting.join().unwrap();
    assert_eq!(wrote, Ok(()), "{:?}", group.nodes[primary].kept.all());
    assert!(held[primary].waited() > 0, "the primary's syncs were held");
    assert_eq!(group.nodes[primary].serving(), view, "its view kept: {:?}", group.nodes[primary].kept.all());
    for node in &group.nodes {
        let s = node.db.session("Y");
        assert!(eventually(|| rows(&s, "SELECT COUNT(*) FROM T") == Ok(vec!["500".into()])), "{:?}", node.kept.all());
    }
    group.stop_all();
}
