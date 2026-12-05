//! A range made new from a backup and the archive (RULES.md D3600,
//! D3601, D3604).

use std::sync::Arc;

use turborel::db::backup::BackupOptions;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::Value;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::pages::RangeSeed;
use super::nodes::{compute, page_node_of};
use super::{addresses, eventually, listening_at, log_node, node_ports};

/// A database of its own in `scratch`, archiving, with rows 1 to 3 in its
/// backup and rows 4 and 5 in its archive alone. The backup's location and
/// the archive's.
fn source(scratch: &Scratch) -> (String, String) {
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
    db.archive_now().unwrap();
    drop(s);
    db.close().unwrap();
    (backup, archive)
}

/// Verifies: [EXTENSION] RULES.md D3600, D3601, D3604. A page node making
/// range 1 new while a seed is given restores the newest backup through
/// the archive into its store, writes the restore's own records to the
/// range's log, and opens it. A compute node then holds every row the
/// backup and the archive held, and writes on, and the page node follows
/// its writes. A range made new with no seed, alongside, is empty.
#[test]
fn a_range_is_seeded_from_a_backup_and_the_archive() {
    let scratch = Scratch::new("ranges_seeded");
    let (backup, archive) = source(&scratch);
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let seed = RangeSeed { backup, archive: Some(archive) };
    let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], Some(seed)));
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is seeded: {:?}", pages.failure(1));

    let (writer, writer_db) = compute(1, &log_nodes, &listen);
    let s = writer_db.session("APP");
    assert_eq!(rows(&s, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "3", "4", "5"]);
    s.run("INSERT INTO T VALUES (6)").unwrap();
    s.commit().unwrap();
    let followed = || pages.database(1).and_then(|db| rows(&db.session("APP"), "SELECT COUNT(*) FROM T").ok());
    assert!(eventually(|| followed() == Some(vec!["6".to_owned()])), "the page node follows");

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
