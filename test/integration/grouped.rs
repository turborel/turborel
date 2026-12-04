//! A database kept by no group made a group of one in place (RULES.md
//! D2930, D2931). `Database::regroup` ends the database's service,
//! recovers it, closes it cleanly and has its directory changed. Where the
//! change fails, the database serves again as it was. A database not
//! opened from its files, or whose log a group keeps, is refused. With no
//! grouping set, ALTER DATABASE REPLICATION MEMBERS is refused as of a
//! database kept by no group.

use std::sync::Mutex;

use turborel::db::{Database, FileLogs, LogStorage, OpenOptions};
use turborel::error::{Code, SqlError};
use turborel::log::{FileLogOptions, Lsn};

use crate::common::{Scratch, os, rows};

/// The group's log storage the tests give, never opened as their
/// directories are not changed.
fn storage() -> Box<dyn LogStorage> {
    Box::new(FileLogs { options: FileLogOptions::default() })
}

/// Verifies: [EXTENSION] RULES.md D2931. A database opened from its files,
/// holding rows, a session open and a transaction of another session's
/// left open, is regrouped, and the change of its directory fails. The
/// change was asked with the position its files hold the log before, past
/// 0, its log ending there, and the regroup fails as it did. The database
/// serves again as it was: its rows held, the transaction left open undone,
/// and a write taken. The sessions of before are refused (SQLCODE -919).
#[test]
fn a_database_whose_directory_cannot_change_serves_as_it_was() {
    let scratch = Scratch::new("grouped-unchanged");
    let db = Database::new();
    db.open_files(&os(), &scratch.dir, &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1), (2)").unwrap();
    s.commit().unwrap();
    let open = db.session("APP");
    open.run("INSERT INTO T VALUES (9)").unwrap();
    let asked = Mutex::new(None);
    let failing = |_: &turborel::db::StorePlace<'_>, through: Lsn| -> turborel::error::Result<()> {
        *asked.lock().unwrap() = Some(through);
        Err(SqlError::new(Code::Io, "[DESIGN] the directory cannot change"))
    };
    let failed = db.regroup(storage(), &failing).unwrap_err();
    assert_eq!(failed.code, Code::Io, "{failed}");
    assert!(asked.lock().unwrap().is_some_and(|through| through > Lsn(0)));
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
    let again = db.session("APP");
    again.run("INSERT INTO T VALUES (3)").unwrap();
    again.commit().unwrap();
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "3"]);
    assert_eq!(s.run("INSERT INTO T VALUES (4)").err().map(|e| e.code), Some(Code::Connection));
    assert_eq!(open.commit().err().map(|e| e.code), Some(Code::Connection));
    db.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2930, D2931. A database kept in memory
/// is refused a regroup (SQLCODE -910), as it was never opened from its
/// files, and so is one whose log a group's log storage keeps. With no
/// grouping set, ALTER DATABASE REPLICATION MEMBERS of a database opened
/// from its files is refused as kept by no group (-910).
#[test]
fn a_database_not_regroupable_is_refused() {
    let never = |_: &turborel::db::StorePlace<'_>, _: Lsn| -> turborel::error::Result<()> { panic!("not asked") };
    let memory = Database::new();
    assert_eq!(memory.regroup(storage(), &never).err().map(|e| e.code), Some(Code::Api));

    let scratch = Scratch::new("grouped-refused");
    let kept = Database::new();
    kept.set_log_storage(storage()).unwrap();
    kept.open_files(&os(), &scratch.path("kept"), &OpenOptions::default()).unwrap();
    assert_eq!(kept.regroup(storage(), &never).err().map(|e| e.code), Some(Code::Api));
    kept.close().unwrap();

    let alone = Database::new();
    alone.open_files(&os(), &scratch.path("alone"), &OpenOptions::default()).unwrap();
    alone.create_user("OWNER", b"x").unwrap();
    alone.set_owner("OWNER").unwrap();
    let refused = alone.session("OWNER").run("ALTER DATABASE REPLICATION MEMBERS '1=db1.example.com:7423'");
    assert_eq!(refused.err().map(|e| e.code), Some(Code::Api));
    alone.close().unwrap();
}
