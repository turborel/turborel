//! A node's settings on a database opened again in place (RULES.md D57,
//! D3321). A node's value is in no image and no log, so a database made
//! again from its first opening, as it is deposed and opened again, takes a
//! state transfer or is regrouped, keeps the values its node's settings
//! were given after it first opened. Each keeps STORAGE.MAX_BYTES,
//! MEMORY.LIMIT_BYTES, BACKUP.TARGETS and PLUGINS.REQUIRE_SIGNED, shown
//! with source NODE, and its storage limit still refuses a change.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, FileLogs, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, SqlError};
use turborel::log::{FileLogOptions, Log, Lsn, MemoryLog};
use turborel::settings::Source;
use turborel::value::Value;

use crate::common::{Scratch, number, os, rows};
use crate::following::{Given, give, last, primary};

/// The node's settings given after the first opening, each with its value
/// as SETTINGS shows it. STORAGE.MAX_BYTES at 1 leaves no room.
const GIVEN: [(&str, &str); 4] = [
    ("STORAGE.MAX_BYTES", "1"),
    ("MEMORY.LIMIT_BYTES", "68719476736"),
    ("BACKUP.TARGETS", "dir:/backups"),
    ("PLUGINS.REQUIRE_SIGNED", "ON"),
];

/// Gives `db` each setting of `GIVEN`.
fn given(db: &Database) {
    db.set_setting("STORAGE.MAX_BYTES", &number(1_i32)).unwrap();
    db.set_setting("MEMORY.LIMIT_BYTES", &number(68_719_476_736_i64)).unwrap();
    db.set_setting("BACKUP.TARGETS", &Value::Char("dir:/backups".into())).unwrap();
    db.set_setting("PLUGINS.REQUIRE_SIGNED", &Value::Char("ON".into())).unwrap();
}

/// Asserts that `db` shows each setting of `GIVEN` with its value and
/// source NODE, after `how`.
fn kept(db: &Database, how: &str) {
    let listed = db.settings().unwrap();
    for (name, value) in GIVEN {
        let found = listed.iter().find(|l| l.definition.name == name).unwrap();
        assert_eq!((found.value.to_string(), found.source), (value.to_owned(), Source::Node), "{name} after {how}");
    }
}

/// The SQLSTATE an INSERT into T on `db` fails with, none if committed.
fn insert(db: &Database, k: i32) -> Option<String> {
    let s = db.session("APP");
    let done = s.run(&format!("INSERT INTO T VALUES ({k}, 'more')")).and_then(|_| s.commit());
    let state = done.err().map(|e| e.sqlstate().to_string());
    assert!(s.rollback().is_ok(), "rolled back");
    state
}

/// A database opened from `fs` to follow `log`, its rows given it, with
/// DATABASE.HOLD_MESSAGE given before it opened.
fn following(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_setting("DATABASE.HOLD_MESSAGE", &Value::Char("moving".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    give(&db, log, holds, last(log));
    db
}

/// Verifies: [DESIGN] RULES.md D3321, a deposition. A following database
/// promoted, as a primary serves, is given its node's settings, and its
/// storage limit refuses a change (SQLSTATE 53100), and DATABASE.HOLD_MESSAGE,
/// given before it first opened, is put back to its default. Deposed and
/// opened again in place, it keeps every one, shown as NODE, the message
/// its default, and promoted again its limit still refuses. Regression test (R-TEST-7). It began again
/// from the settings it had as it first opened, so a primary deposed lost
/// STORAGE.MAX_BYTES and took changes past it.
#[test]
fn a_deposed_database_keeps_its_nodes_settings() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    drop(primary(&log));
    let db = following(&fs, &log);
    db.promote(Arc::new(MemoryLog::new()) as Arc<dyn Log>).unwrap();
    given(&db);
    db.reset_setting("DATABASE.HOLD_MESSAGE").unwrap();
    assert_eq!(insert(&db, 3).as_deref(), Some("53100"), "serving");
    db.depose().unwrap();
    db.reopen().unwrap();
    kept(&db, "a deposition");
    let message = db.settings().unwrap().into_iter().find(|l| l.definition.name == "DATABASE.HOLD_MESSAGE").unwrap();
    assert_eq!((message.value.to_string(), message.source), (String::new(), Source::Default), "put back to its default");
    db.promote(Arc::new(MemoryLog::new()) as Arc<dyn Log>).unwrap();
    assert_eq!(insert(&db, 3).as_deref(), Some("53100"), "promoted again");
}

/// Verifies: [DESIGN] RULES.md D3321, a state transfer. A following
/// database given its node's settings installs a primary's export, as a
/// backup behind does, and keeps every one, shown as NODE. Promoted, its
/// limit refuses a change. Regression test (R-TEST-7). It took the
/// settings it had as it first opened.
#[test]
fn a_state_transfer_keeps_the_nodes_settings() {
    let scratch = Scratch::new("node-settings-transfer");
    let log = Arc::new(MemoryLog::new());
    let source = Database::new();
    source.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    source.open_files(&os(), &scratch.path("source"), &OpenOptions::default()).unwrap();
    source.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHAR(10))").unwrap();
    let s = source.session("APP");
    s.run("INSERT INTO T VALUES (1, 'one')").unwrap();
    s.commit().unwrap();
    drop(s);
    source.checkpoint().unwrap();
    let db = Database::new();
    db.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    db.open_following(&os(), &scratch.path("follower"), &OpenOptions::default()).unwrap();
    given(&db);
    let holds = Standby::import(&db, source.export().unwrap()).unwrap();
    assert!(holds > Lsn(0), "{holds:?}");
    kept(&db, "a state transfer");
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T").unwrap(), ["1"]);
    db.promote(Arc::new(MemoryLog::new()) as Arc<dyn Log>).unwrap();
    assert_eq!(insert(&db, 2).as_deref(), Some("53100"));
    db.close().unwrap();
    source.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3321, a regroup. A database serving
/// from its files is given its node's settings and regrouped, its service
/// ended and begun again twice as its directory's change fails. It keeps
/// every one, shown as NODE, and its limit still refuses a change.
/// Regression test (R-TEST-7). It took the settings it had as it first
/// opened.
#[test]
fn a_regroup_keeps_the_nodes_settings() {
    let scratch = Scratch::new("node-settings-regroup");
    let db = Database::new();
    db.open_files(&os(), &scratch.dir, &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHAR(10))").unwrap();
    given(&db);
    let failing = |_: &turborel::db::StorePlace<'_>, _: Lsn| -> turborel::error::Result<()> {
        Err(SqlError::new(Code::Io, "[DESIGN] the directory cannot change"))
    };
    let storage = Box::new(FileLogs { options: FileLogOptions::default() });
    assert_eq!(db.regroup(storage, &failing).err().map(|e| e.code), Some(Code::Io));
    kept(&db, "a regroup");
    assert_eq!(insert(&db, 1).as_deref(), Some("53100"));
    db.close().unwrap();
}
