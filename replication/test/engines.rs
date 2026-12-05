//! Tables of a storage engine keeping state outside the database's
//! directory and log (RULES.md D57): FILES of the example plug-in
//! (`plugin/examples/plugin_example/files.rs`), whose rows are in its
//! program's care. No state transfer carries them, so a database holding
//! one is not exported, opened to follow, given a group's records or
//! promoted, and a replicated database makes none, each refused with
//! SQLCODE -900, SQLSTATE TBR02.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use turborel::db::{Database, MEMBER, OpenOptions, Standby, record_member_file};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Lsn, MemoryLog};
use turborel::value::Value;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use crate::processes::program;

/// The example installed in `scratch` as extension KEEPER, serving the
/// engine FILES: the directory of plug-ins holding it.
fn installed(scratch: &Scratch) -> PathBuf {
    let root = scratch.path("plugins");
    let dir = root.join("KEEPER").join("1.0.0");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = format!("plugin_example{}", std::env::consts::EXE_SUFFIX);
    let manifest = format!("NAME KEEPER; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE '{exe}';\nSTORAGE ENGINE FILES BATCH 100;\n");
    std::fs::write(dir.join("turborel-plugin.manifest"), manifest).unwrap();
    if std::fs::hard_link(program(), dir.join(&exe)).is_err() {
        std::fs::copy(program(), dir.join(&exe)).unwrap();
    }
    root
}

/// A database allowed the plug-ins in `root`.
fn allowed(root: &Path) -> Database {
    let db = Database::new();
    db.set_setting("PLUGINS.DIRECTORIES", &Value::Char(root.display().to_string().into())).unwrap();
    db
}

/// `db` with schema U and extension KEEPER created, and table T of FILES
/// holding two rows if `filled`.
fn keeping(db: &Database, filled: bool) {
    db.schema("CREATE SCHEMA AUTHORIZATION U").unwrap();
    let s = db.session("U");
    s.run("CREATE EXTENSION keeper").unwrap();
    if filled {
        s.run("CREATE TABLE T (K INTEGER) USING FILES").unwrap();
        s.run("INSERT INTO T VALUES (1), (2)").unwrap();
    }
    s.commit().unwrap();
}

/// Panics unless `e` refuses a table kept elsewhere.
fn kept_elsewhere(e: &SqlError) {
    assert_eq!((e.code, e.sqlstate().as_str()), (Code::Unsupported, "TBR02"), "{e}");
    assert!(e.msg.contains("U.T") && e.msg.to_uppercase().contains("FILES"), "{e}");
}

/// Verifies: [DESIGN] RULES.md D57: a database kept in files holding a
/// table of FILES, its rows kept by the example's program, is not exported
/// (SQLCODE -900, SQLSTATE TBR02), as no state transfer would carry them,
/// and is not opened to follow a group's log while it holds one: it then
/// serves no change, and reads go on.
#[test]
fn a_table_kept_elsewhere_is_neither_exported_nor_followed() {
    let scratch = Scratch::new("engine-kept-elsewhere-export");
    let root = installed(&scratch);
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let dir = scratch.path("db");
    let db = allowed(&root);
    db.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
    keeping(&db, true);
    db.checkpoint().unwrap();
    let Err(refused) = db.export() else { panic!("an export leaving the rows of T behind") };
    kept_elsewhere(&refused);
    db.close().unwrap();
    drop(db);

    // The directory taken as a member's, as its member file then records
    // (RULES.md D3670).
    record_member_file(&*fs, &dir, MEMBER).unwrap();
    let follower = allowed(&root);
    kept_elsewhere(&follower.open_following(&fs, &dir, &OpenOptions::default()).unwrap_err());
    let s = follower.session("U");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T"), Ok(vec!["2".to_owned()]), "reads go on");
    assert_eq!(s.run("INSERT INTO T VALUES (3)").err().map(|e| e.code), Some(Code::TransactionState));
}

/// Verifies: [DESIGN] RULES.md D57: a database a group keeps, promoted,
/// makes no table of FILES (SQLCODE -900, SQLSTATE TBR02), and makes one
/// of the row store, which the log and its files carry; a database
/// holding a table of FILES is neither promoted nor given a group's
/// records.
#[test]
fn a_replicated_database_makes_no_table_kept_elsewhere() {
    let scratch = Scratch::new("engine-kept-elsewhere-create");
    let root = installed(&scratch);
    let db = allowed(&root);
    keeping(&db, false);
    db.promote(Arc::new(MemoryLog::new())).unwrap();
    let s = db.session("U");
    kept_elsewhere(&s.run("CREATE TABLE T (K INTEGER) USING FILES").unwrap_err());
    s.run("CREATE TABLE R (K INTEGER)").unwrap();
    s.run("INSERT INTO R VALUES (1)").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T"), Err(Code::SyntaxRule), "T was not made");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM R"), Ok(vec!["1".to_owned()]));

    let holding = allowed(&root);
    keeping(&holding, true);
    kept_elsewhere(&holding.promote(Arc::new(MemoryLog::new())).unwrap_err());
    let mut none = std::iter::empty::<Result<(Lsn, Vec<u8>)>>();
    kept_elsewhere(&Standby::replay(&holding, &mut none).unwrap_err());
    let h = holding.session("U");
    h.run("INSERT INTO T VALUES (3)").unwrap();
    h.commit().unwrap();
    assert_eq!(rows(&h, "SELECT COUNT(*) FROM T"), Ok(vec!["3".to_owned()]), "it serves as it did");
}
