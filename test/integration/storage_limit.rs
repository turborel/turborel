//! The storage limit of a database (RULES.md D1480, D1482). Its bytes on
//! disk are counted as its files change and found again by one walk as it
//! opens, after a crash too. A change that would pass STORAGE.MAX_BYTES is
//! refused with SQLSTATE 53100 while reads go on, a DELETE and a DROP are
//! still taken, and a checkpoint still runs. The limit is raised and
//! lowered as the database runs. One large statement stays within it, and
//! a large object is refused before it is written.

use std::path::Path;

use turborel::db::{Database, OpenOptions, Opened, Session, Standby};
use turborel::error::{Code, SqlError};
use turborel::params::Params;
use turborel::value::lob::Lob;
use turborel::value::{DataType, Value};

use crate::common::{Scratch, after_crash, number, rows, small_pool};

/// The class and subclass origins of the condition of `s`'s last statement
/// [ISO/IEC 9075:1992 §18.1 GR3b, GR3c].
fn origins(s: &Session) -> (String, String) {
    let text = DataType::character(128);
    let mut p = Params::new().declare("C", text.clone(), Value::Null).declare("S", text, Value::Null);
    s.execute("GET DIAGNOSTICS EXCEPTION 1 C = CLASS_ORIGIN, S = SUBCLASS_ORIGIN", &mut p).unwrap();
    (p.value("C").to_string().trim_end().to_owned(), p.value("S").to_string().trim_end().to_owned())
}

/// The bytes of every file under `dir`, walked by the operating system.
/// Each length is read from the file itself, not from the listing of its
/// directory, which on Windows gives a file held open and growing the
/// length it had before (RULES.md D1480).
fn walked(dir: &Path) -> u64 {
    let mut total = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = std::fs::metadata(&path).unwrap();
        total += if meta.is_dir() { walked(&path) } else { meta.len() };
    }
    total
}

/// The database in `dir`, opened as after a crash, with a small pool and
/// short log segments, its background work run only when asked, and APP
/// owning it.
fn open(dir: &Path) -> (Database, Opened) {
    let db = Database::new();
    small_pool(&db, 32);
    db.set_setting("LOG.SEGMENT_BYTES", &number(16 * 1024)).unwrap();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    (db, opened)
}

/// Defines APP.T and makes APP the owner.
fn define(db: &Database) {
    db.create_user("APP", b"").unwrap();
    db.set_owner("APP").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER, V CHAR(200))").unwrap();
}

/// Inserts rows `from` up to `to` into APP.T and commits them.
fn fill(db: &Database, from: i64, to: i64) -> Result<(), SqlError> {
    let s = db.session("APP");
    for k in from..to {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'v{k}')"))?;
    }
    s.commit()
}

/// Verifies: [DESIGN] RULES.md D1480, the count of a database's bytes on
/// disk. It is what the operating system finds in its directory as it
/// runs, after a checkpoint, after a crash and recovery, and after a
/// clean close, with no walk per statement.
#[test]
fn the_bytes_on_disk_are_the_files_after_a_crash_and_recovery() {
    let scratch = Scratch::new("storage-count");
    let dir = scratch.path("db");
    let (crashed, _) = open(&dir);
    define(&crashed);
    let empty = crashed.bytes_on_disk().unwrap();
    fill(&crashed, 0, 2_000).unwrap();
    assert_eq!(crashed.bytes_on_disk().unwrap(), walked(&dir), "as it runs");
    crashed.checkpoint().unwrap();
    assert_eq!(crashed.bytes_on_disk().unwrap(), walked(&dir), "after a checkpoint");
    fill(&crashed, 2_000, 2_500).unwrap();
    let held = crashed.session("APP");
    held.run("INSERT INTO T VALUES (-1, 'open at the crash')").unwrap();
    let (db, opened) = open(&dir);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(db.bytes_on_disk().unwrap(), walked(&dir), "after recovery");
    assert_eq!(rows(&db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["2500".to_owned()]));
    db.close().unwrap();
    let (again, _) = open(&dir);
    assert_eq!(again.bytes_on_disk().unwrap(), walked(&dir), "after a clean close");
    assert!(again.bytes_on_disk().unwrap() > empty, "the rows are counted");
    drop((held, crashed, db, again));
    assert_eq!(Database::new().bytes_on_disk().unwrap(), 0, "a database of no directory");
}

/// Verifies: [DESIGN] RULES.md D1482, a change past STORAGE.MAX_BYTES. It
/// is refused with SQLCODE -918 and SQLSTATE 53100, of class and subclass
/// origin TURBOREL [ISO/IEC 9075-2:2023 §24.1], while queries and a
/// DELETE still run. Raised to no limit at run time by SET DATABASE, the change is taken,
/// and lowered again it is refused again. A DROP of what filled the files
/// is taken, and once a checkpoint has freed its pages and the log behind
/// it, the room comes back under the same limit.
#[test]
fn a_change_past_the_limit_is_refused_and_room_comes_back() {
    let scratch = Scratch::new("storage-limit");
    let dir = scratch.path("db");
    let (db, _) = open(&dir);
    define(&db);
    fill(&db, 0, 10).unwrap();
    db.checkpoint().unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION BIG CREATE TABLE B (K INTEGER, V CHAR(200))").unwrap();
    let big = db.session("BIG");
    for k in 0..20_000 {
        big.run(&format!("INSERT INTO B VALUES ({k}, 'b{k}')")).unwrap();
    }
    big.commit().unwrap();
    drop(big);
    // The log of B's rows is still held, as no checkpoint has taken them.
    let full = db.bytes_on_disk().unwrap();
    let own = db.session("APP");
    own.run(&format!("SET DATABASE STORAGE.MAX_BYTES = {full}")).unwrap();
    let refused = fill(&db, 10, 11).unwrap_err();
    assert_eq!((refused.code, refused.sqlstate().to_string()), (Code::Resources, "53100".to_owned()), "{refused}");
    assert_eq!(rows(&own, "SELECT COUNT(*) FROM T"), Ok(vec!["10".to_owned()]), "reads go on");
    assert_eq!(own.run("INSERT INTO T VALUES (99, 'x')").map_err(|e| e.code).err(), Some(Code::Resources));
    assert_eq!(origins(&own), ("TURBOREL".to_owned(), "TURBOREL".to_owned()), "class 53 is the implementation's");
    own.run("DELETE FROM T WHERE K = 0").unwrap();
    own.commit().unwrap();
    own.run("SET DATABASE STORAGE.MAX_BYTES = 0").unwrap();
    fill(&db, 10, 11).unwrap();
    let now = db.bytes_on_disk().unwrap();
    own.run(&format!("SET DATABASE STORAGE.MAX_BYTES = {now}")).unwrap();
    assert_eq!(fill(&db, 11, 12).map_err(|e| e.code), Err(Code::Resources), "lowered again");
    db.session("BIG").run("DROP TABLE B CASCADE").unwrap();
    db.session("BIG").commit().unwrap();
    db.checkpoint().unwrap();
    db.checkpoint().unwrap();
    let freed = db.bytes_on_disk().unwrap();
    fill(&db, 11, 12).unwrap_or_else(|e| panic!("{e}: {freed} bytes after the DROP and a checkpoint, of {now}"));
    assert_eq!(rows(&own, "SELECT COUNT(*) FROM T"), Ok(vec!["11".to_owned()]), "ten, one deleted, two added");
    drop((own, db));
}

/// Verifies: [DESIGN] RULES.md D1482, a transaction that grows past the
/// limit as it runs. The run of records it writes before its commit is
/// admitted as its commit is, so a long transaction is refused as its
/// records near the limit, and rolled back the database takes changes
/// again once the limit is raised.
#[test]
fn a_long_transaction_is_refused_as_its_records_pass_the_limit() {
    let scratch = Scratch::new("storage-long");
    let dir = scratch.path("db");
    let (db, _) = open(&dir);
    define(&db);
    fill(&db, 0, 10).unwrap();
    db.checkpoint().unwrap();
    let limit = db.bytes_on_disk().unwrap() * 4 + 4 * 1024 * 1024;
    db.set_setting("STORAGE.MAX_BYTES", &number(i128::from(limit))).unwrap();
    let s = db.session("APP");
    let stopped = (10..200_000).find_map(|k| s.run(&format!("INSERT INTO T VALUES ({k}, 'long')")).err());
    let e = stopped.expect("the transaction is stopped by the limit");
    assert_eq!(e.sqlstate().to_string(), "53100", "{e}");
    s.rollback().unwrap();
    db.set_setting("STORAGE.MAX_BYTES", &number(0)).unwrap();
    fill(&db, 10, 11).unwrap();
    drop((s, db));
}

/// The bytes of the files under `dir` whose names begin with `prefix`,
/// each read from the file itself, as `walked` reads them.
fn walked_named(dir: &Path, prefix: &str) -> u64 {
    let named = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().starts_with(prefix);
    std::fs::read_dir(dir).unwrap().map(Result::unwrap).filter(named).map(|e| std::fs::metadata(e.path()).unwrap().len()).sum()
}

/// The reserve of the database in `dir`, opened by `open`, as D1482
/// derives it. Twice the side files and the pool of 32 pages, and the
/// catalog and a segment of 16 KiB.
fn reserve(dir: &Path) -> u64 {
    2 * (walked_named(dir, "data.shadow") + 32 * 8192) + walked_named(dir, "catalog.") + 16 * 1024
}

/// The database in `dir` with APP.S holding 3,000 rows, checkpointed.
fn sourced(dir: &Path) -> Database {
    let (db, _) = open(dir);
    define(&db);
    let src = db.session("APP");
    src.run("CREATE TABLE S (K INTEGER, V CHAR(200))").unwrap();
    src.commit().unwrap();
    for k in 0..3_000 {
        src.run(&format!("INSERT INTO S VALUES ({k}, 's')")).unwrap();
    }
    src.commit().unwrap();
    db.checkpoint().unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D1482, the reserve and a commit admitted
/// for its records. With the limit the bytes counted, the reserve derived
/// of the side files, the pool, the catalog and a segment, and room for
/// a statement's records, the statement runs. With the limit lowered as
/// it runs to a little more than that reserve, the commit of its records,
/// more than that little, is refused with SQLSTATE 53100, and its rows
/// are undone.
#[test]
fn a_commit_whose_records_pass_the_limit_is_refused() {
    let scratch = Scratch::new("storage-commit");
    let dir = scratch.path("db");
    let db = sourced(&dir);
    let under = db.bytes_on_disk().unwrap() + reserve(&dir);
    db.set_setting("STORAGE.MAX_BYTES", &number(i128::from(under + 4 * 1024 * 1024))).unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T SELECT K, V FROM S").unwrap();
    db.set_setting("STORAGE.MAX_BYTES", &number(i128::from(under + 64 * 1024))).unwrap();
    let e = s.commit().unwrap_err();
    assert_eq!((e.code, e.sqlstate().to_string()), (Code::Resources, "53100".to_owned()), "{e}");
    db.set_setting("STORAGE.MAX_BYTES", &number(0)).unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T"), Ok(vec!["0".to_owned()]), "undone");
    drop((s, db));
}

/// Verifies: [DESIGN] RULES.md D1482, each record admitted. With the
/// files and the reserve 64 KiB under the limit, an UPDATE of 1,000 rows,
/// whose records together are less than a run of `HELD_BYTES`, is refused with SQLSTATE
/// 53100 at the record that passes the limit, not at its commit, and the
/// files stay within the limit.
#[test]
fn a_long_update_is_refused_at_the_record_that_passes_the_limit() {
    let scratch = Scratch::new("storage-update");
    let dir = scratch.path("db");
    let db = sourced(&dir);
    let space = db.space().unwrap();
    let limit = space.used + space.reserve + 64 * 1024;
    db.set_setting("STORAGE.MAX_BYTES", &number(i128::from(limit))).unwrap();
    let s = db.session("APP");
    let e = s.run("UPDATE S SET V = 'w' WHERE K < 1000").unwrap_err();
    assert_eq!(e.sqlstate().to_string(), "53100", "{e}");
    let after = walked(&dir);
    assert!(after <= limit, "{after} bytes past the limit {limit}");
    s.rollback().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM S WHERE V = 'w'"), Ok(vec!["0".to_owned()]), "undone");
    drop((s, db));
}

/// Verifies: [DESIGN] RULES.md D1482, the bound on what one statement
/// writes past its admissions. A single INSERT copying 1,000 rows of a
/// BLOB of 5,000 octets each, begun with the files and the reserve 3 MiB
/// under the limit, goes a row at a time, as rows holding large objects
/// do. It writes each object, runs of its records to the log and pages
/// back from a pool of 32 pages as it goes, each chunk and record admitted
/// for every byte held. It is refused with SQLSTATE 53100 as its records
/// near the limit, and the files are then within the limit and its
/// reserve, and within the limit itself, as one row's pages fit the pool.
#[test]
fn a_large_statement_begun_under_the_limit_stays_within_it() {
    let scratch = Scratch::new("storage-bound");
    let dir = scratch.path("db");
    let (db, _) = open(&dir);
    define(&db);
    let s = db.session("APP");
    s.run("CREATE TABLE L (K INTEGER, B BLOB)").unwrap();
    s.run("CREATE TABLE M (K INTEGER, B BLOB)").unwrap();
    s.commit().unwrap();
    let p = s.prepare("INSERT INTO L VALUES (?, ?)").unwrap();
    for k in 0..1_000_u32 {
        let octets = vec![u8::try_from(k % 251).unwrap(); 5_000];
        s.execute_prepared(&p, &[number(k), Value::Lob(Lob::of_octets(&octets))]).unwrap();
    }
    s.commit().unwrap();
    db.checkpoint().unwrap();
    let space = db.space().unwrap();
    let (before, reserve) = (walked(&dir), space.reserve);
    let limit = space.used + reserve + 3 * 1024 * 1024;
    db.set_setting("STORAGE.MAX_BYTES", &number(i128::from(limit))).unwrap();
    let e = s.run("INSERT INTO M SELECT K, B FROM L").unwrap_err();
    assert_eq!(e.sqlstate().to_string(), "53100", "{e}");
    let after = walked(&dir);
    let seen = format!("{before} bytes before, {after} after, the limit {limit}, the reserve {reserve}");
    assert!(after <= limit + reserve, "past the limit and its reserve: {seen}");
    assert!(after <= limit, "past the limit: {seen}");
    assert!(after > before + 32 * 8192, "it wrote more than the pool holds as it ran: {seen}");
    s.rollback().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM M"), Ok(vec!["0".to_owned()]), "undone");
    drop((s, db));
}

/// Verifies: [DESIGN] RULES.md D1482, a large object admitted before it is
/// written. With the files and the reserve 64 KiB under the limit, an
/// INSERT of a BLOB of 1 MiB is refused with SQLSTATE 53100 at its first
/// chunk of 256 KiB, before the chunk is written, so the files grow by
/// less than a chunk.
#[test]
fn a_large_object_past_the_limit_is_refused_before_it_is_written() {
    let scratch = Scratch::new("storage-lob");
    let dir = scratch.path("db");
    let (db, _) = open(&dir);
    define(&db);
    let s = db.session("APP");
    s.run("CREATE TABLE L (K INTEGER, B BLOB)").unwrap();
    s.commit().unwrap();
    db.checkpoint().unwrap();
    let before = walked(&dir);
    db.set_setting("STORAGE.MAX_BYTES", &number(i128::from(before + reserve(&dir) + 64 * 1024))).unwrap();
    let p = s.prepare("INSERT INTO L VALUES (1, ?)").unwrap();
    let e = s.execute_prepared(&p, &[Value::Lob(Lob::of_octets(&vec![7; 1 << 20]))]).unwrap_err();
    assert_eq!(e.sqlstate().to_string(), "53100", "{e}");
    let grown = walked(&dir) - before;
    assert!(grown < 64 * 1024, "{grown} bytes written, a chunk among them");
    s.rollback().unwrap();
    drop((s, db));
}

/// Verifies: [EXTENSION] RULES.md D1487, D1480, D1482. The bytes on disk
/// of a database's counts, which SERVER shows as BYTES_ON_DISK, are the
/// count STORAGE.MAX_BYTES admits a change against, and what the
/// operating system finds in its directory, as rows are written, after a
/// checkpoint and after recovery. A limit of that count refuses the next
/// change that adds. A database of no directory counts none.
#[test]
fn the_counted_bytes_on_disk_are_what_the_storage_limit_sees() {
    let scratch = Scratch::new("storage-counted");
    let dir = scratch.path("db");
    let (crashed, _) = open(&dir);
    define(&crashed);
    let seen = |db: &Database| (db.counted().bytes_on_disk, Some(db.bytes_on_disk().unwrap()), Some(walked(&dir)));
    let same = |(counted, limit, files): (Option<u64>, Option<u64>, Option<u64>)| counted == limit && limit == files;
    fill(&crashed, 0, 1_000).unwrap();
    assert!(same(seen(&crashed)), "as it runs {:?}", seen(&crashed));
    crashed.checkpoint().unwrap();
    assert!(same(seen(&crashed)), "after a checkpoint {:?}", seen(&crashed));
    fill(&crashed, 1_000, 1_200).unwrap();
    let (db, _) = open(&dir);
    assert!(same(seen(&db)), "after recovery {:?}", seen(&db));
    let counted = db.counted().bytes_on_disk.unwrap();
    db.session("APP").run(&format!("SET DATABASE STORAGE.MAX_BYTES = {counted}")).unwrap();
    assert_eq!(fill(&db, 1_200, 1_201).unwrap_err().sqlstate().to_string(), "53100", "the limit of the count shown");
    drop((crashed, db));
    assert_eq!(Database::new().counted().bytes_on_disk, None, "a database of no directory");
}
