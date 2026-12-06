//! A range made new from a backup and the archive (RULES.md D3600,
//! D3601, D3604, D3608, D3609).

use std::sync::{Arc, Mutex};

use turborel::backup::seed::RecoveryTarget;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, OpenOptions};
use turborel::diagnostics::{Diagnostics, Event, Restored};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::Value;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::client::LogClient;
use super::super::pages::{RangeSeed, RangeState, seed_held};
use super::nodes::{TICK, compute, page_node_of};
use super::{addresses, eventually, listening_at, log_node, node_ports};
use crate::settings::cluster::{RANGES, SEED_ARCHIVE, SEED_BACKUP, SEED_UNTIL_POINT};

/// A database of its own in `scratch`, archiving, with rows 1 to 3 in its
/// backup, and rows 4 and 5, the restore point FIVE and row 6 in its
/// archive alone. The backup's location and the archive's.
pub(super) fn source(scratch: &Scratch) -> (String, String) {
    let db = Database::new();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, &scratch.path("source"), &OpenOptions::default()).unwrap();
    let archive = format!("dir:{}", scratch.path("archive").display());
    let backup = format!("dir:{}", scratch.path("backup").display());
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1), (2), (3)").unwrap();
    s.commit().unwrap();
    db.backup(&BackupOptions { location: backup.clone(), ..BackupOptions::default() }).unwrap();
    s.run("INSERT INTO T VALUES (4), (5)").unwrap();
    s.commit().unwrap();
    db.create_restore_point("FIVE").unwrap();
    s.run("INSERT INTO T VALUES (6)").unwrap();
    s.commit().unwrap();
    db.archive_now().unwrap();
    drop(s);
    db.close().unwrap();
    (backup, archive)
}

/// Verifies: [EXTENSION] RULES.md D3600, D3601, D3604, D3670. A page node making
/// range 1 new while a seed is given restores the newest backup through
/// the archive into its store, writes the restore's own records to the
/// range's log, and opens it. A compute node then holds every row the
/// backup and the archive held, and writes on, and the page node follows
/// its writes. A range made new with no seed, alongside, is empty. So a
/// range is started from a backup as its page node starts.
///
/// Regression test (R-TEST-7). A restore records its directory
/// standalone (D3670), and a following database refuses such a directory,
/// so a range seeded was never opened.
#[test]
fn a_range_is_seeded_from_a_backup_and_the_archive() {
    let scratch = Scratch::new("ranges_seeded");
    let (backup, archive) = source(&scratch);
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let seed = RangeSeed { backup, archive: Some(archive), until: RecoveryTarget::End };
    let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], Some(seed)));
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is seeded: {:?}", pages.failure(1));

    let (writer, writer_db) = compute(1, &log_nodes, &listen);
    let s = writer_db.session("APP");
    assert_eq!(rows(&s, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "3", "4", "5", "6"]);
    s.run("INSERT INTO T VALUES (7)").unwrap();
    s.commit().unwrap();
    let followed = || pages.database(1).and_then(|db| rows(&db.session("APP"), "SELECT COUNT(*) FROM T").ok());
    assert!(eventually(|| followed() == Some(vec!["7".to_owned()])), "the page node follows");

    pages.keep(&page_db, 2, None).unwrap();
    assert!(eventually(|| pages.replayed(2).is_some()), "range 2 is made: {:?}", pages.failure(2));
    let empty = pages.database(2).unwrap();
    assert!(rows(&empty.session("APP"), "SELECT COUNT(*) FROM T").is_err(), "range 2 holds no table");
    drop(s);
    writer.stop();
    drop(writer_db.close());
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D3604, D3607. A compute node pins a
/// checkpoint before it claims its range. Range 7's seed is held after the
/// seed's own claim and before its records, the range SEEDING, while a
/// compute node for it starts. No claim of the writer's lands meanwhile:
/// the claim in force stays the seed's, of no address, and the node has
/// not started. Let go, the seed ends, and the node claims, opens the
/// range and holds every row of the backup and the archive.
///
/// Regression test (R-TEST-7). A compute node claimed before it pinned,
/// so a writer started during a seed fenced the seed's claim and its
/// records were never written.
#[test]
fn a_writer_claims_no_range_while_it_is_seeded() {
    let scratch = Scratch::new("ranges_seed_held");
    let (backup, archive) = source(&scratch);
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    seed_held::hold(7);
    let seed = RangeSeed { backup, archive: Some(archive), until: RecoveryTarget::End };
    let (pages, _page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[7], Some(seed)));
    let client = LogClient::new(7, &log_nodes, None, (TICK.saturating_mul(100), TICK));
    let claimed = || client.status().ok().filter(|s| s.known && s.epoch > 0);
    assert!(eventually(|| claimed().is_some()), "the seed claims range 7");
    assert_eq!(pages.states(), [(7, RangeState::Seeding)]);
    let seed_claim = claimed().unwrap();
    std::thread::scope(|scope| {
        let starting = scope.spawn(|| compute(7, &log_nodes, &listen));
        std::thread::sleep(TICK.saturating_mul(50));
        let now = client.status().unwrap();
        assert_eq!((now.epoch, now.leader.as_str()), (seed_claim.epoch, ""), "no writer's claim lands while seeded");
        assert!(!starting.is_finished(), "the writer waits for the seed");
        seed_held::release(7);
        let (writer, writer_db) = starting.join().unwrap();
        let s = writer_db.session("APP");
        assert_eq!(rows(&s, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "3", "4", "5", "6"]);
        assert!(client.status().unwrap().epoch > seed_claim.epoch, "the writer claimed after the seed");
        drop(s);
        writer.stop();
        drop(writer_db.close());
    });
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}

/// The restores a page node tells (`Event::Restored`).
struct Told(Arc<Mutex<Vec<Restored>>>);

impl Diagnostics for Told {
    fn event(&self, event: &Event) {
        if let Event::Restored(done) = event {
            self.0.lock().unwrap().push(done.clone());
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D3600, D3602, D3608, D3609. A page node
/// running with range 1 alone is given a seed to the restore point FIVE
/// by its settings, the point's name in small letters, and then
/// CLUSTER.RANGES naming range 2, which it seeds while it runs. Range 2
/// holds rows 1 to 5, those of the backup and of the archive to the
/// point, and not row 6, written after it. The node tells the restore
/// once, as an event naming the range, the backup and the records
/// replayed, as `turboreld --restore` reports one.
#[test]
fn a_running_page_node_seeds_a_range_to_a_restore_point() {
    let scratch = Scratch::new("ranges_seeded_point");
    let (backup, archive) = source(&scratch);
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], None));
    let told = Arc::new(Mutex::new(Vec::new()));
    page_db.set_diagnostics(Box::new(Told(Arc::clone(&told)))).unwrap();
    for (name, value) in [(SEED_BACKUP, backup.as_str()), (SEED_ARCHIVE, archive.as_str()), (SEED_UNTIL_POINT, "five")] {
        page_db.set_setting(name, &Value::Char(value.into())).unwrap();
    }
    page_db.set_setting(RANGES, &Value::Char("1,2".into())).unwrap();
    assert!(eventually(|| pages.replayed(2).is_some()), "range 2 is seeded: {:?}", pages.failure(2));

    let (writer, writer_db) = compute(2, &log_nodes, &listen);
    assert_eq!(rows(&writer_db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "3", "4", "5"]);
    let told = told.lock().unwrap().clone();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    let done = told.first().unwrap();
    assert_eq!(done.range, 2);
    assert!(!done.backup.is_empty() && done.records > 0 && done.last > 0, "what the restore did: {done:?}");
    writer.stop();
    drop(writer_db.close());
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}
