//! A database's settings fixed at creation (RULES.md D36). Its files' page
//! size, checksum, encodings and log segment size are given before it is
//! created and recorded in it, so it opens again with no options. Its
//! buffer pool is given as it opens.

use std::path::Path;

use turborel::db::{Database, OpenOptions, Opened};
use turborel::disk::io::OpenMode;
use turborel::error::Code;
use turborel::hash::crc::{CRC32_ISCSI, Crc, CrcParams};
use turborel::hash::{HashFunction, HashId};
use turborel::value::Value;

use crate::common::{RunLength, Scramble, Scratch, after_crash, number, os, rows};
use crate::database::files_at;

/// A CRC of its own name and id, a hash function a plug-in registers.
fn plugged() -> Box<dyn HashFunction> {
    Box::new(Crc::new(CrcParams { id: HashId(9001), name: "TEST-CRC", ..CRC32_ISCSI }).unwrap())
}

/// The character string `s`, as a setting's value.
fn text(s: &str) -> Value {
    Value::Char(s.into())
}

/// A database opened from `dir`, `prepare`d first.
fn open(dir: &Path, prepare: impl FnOnce(&Database)) -> turborel::error::Result<(Database, Opened)> {
    let db = Database::new();
    prepare(&db);
    db.open_files(&after_crash(), dir, &OpenOptions::default()).map(|opened| (db, opened))
}

/// Schema A with table T, holding 300 rows of text that repeats, written
/// and committed.
fn fill(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL UNIQUE, S CHAR(200))").unwrap();
    let s = db.session("A");
    for k in 0..300 {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'plain text {k}')")).unwrap();
    }
    s.commit().unwrap();
}

/// What the files under database directory `dir` hold, all together, as
/// a process opening it after a crash reads them. A path that cannot be
/// read as a directory is a file.
fn all_bytes(dir: &Path) -> Vec<u8> {
    let (fs, held) = files_at(dir);
    let (mut all, mut left) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(path) = left.pop() {
        if let Ok(entries) = fs.read_dir(&path) {
            left.extend(entries);
        } else {
            let file = fs.open(&path, OpenMode::ReadOnly).unwrap();
            let mut bytes = vec![0; usize::try_from(file.size().unwrap()).unwrap()];
            if !bytes.is_empty() {
                file.read_exact_at(&mut bytes, 0).unwrap();
            }
            all.extend(bytes);
        }
    }
    drop(held);
    all
}

/// Verifies: [DESIGN] RULES.md D30, D36. Settings given before a database
/// is created fix its files' formats, recorded in it. It opens again with
/// no options and keeps them. Its log is in segments of the size given,
/// and its files are checksummed with the hash function given, which must
/// be registered to read them.
#[test]
fn a_database_keeps_the_formats_it_was_created_with() {
    let scratch = Scratch::new("creation-formats");
    let dir = scratch.path("db");
    // Its log is counted through the file system it is open in, before a
    // close's checkpoint lets the older segments go.
    let fs = after_crash();
    let db = Database::new();
    db.register_hash_function(plugged()).unwrap();
    db.set_setting("STORAGE.PAGE_BYTES", &number(16384)).unwrap();
    db.set_setting("STORAGE.CHECKSUM", &text("test-crc")).unwrap();
    db.set_setting("LOG.SEGMENT_BYTES", &number(8192)).unwrap();
    assert_eq!(db.open_files(&fs, &dir, &OpenOptions::default()).unwrap(), Opened::Created);
    fill(&db);
    let segments = fs.read_dir(&dir.join("log")).unwrap().len();
    assert!(segments > 2, "segments of 8 KiB: {segments}");
    db.close().unwrap();
    drop(db);

    assert_eq!(open(&dir, |_| {}).err().map(|e| e.code), Some(Code::Api), "TEST-CRC is not registered");
    let (db, opened) = open(&dir, |db| db.register_hash_function(plugged()).unwrap()).unwrap();
    assert_eq!(opened, Opened::Reopened);
    assert_eq!(rows(&db.session("A"), "SELECT COUNT(*) FROM T"), Ok(vec!["300".into()]));
    let kept = |name: &str| db.setting(name).unwrap().to_string();
    assert_eq!(
        (kept("STORAGE.PAGE_BYTES"), kept("STORAGE.CHECKSUM"), kept("LOG.SEGMENT_BYTES")),
        ("16384".into(), "TEST-CRC".into(), "8192".into())
    );
    let shown = rows(
        &db.session("A"),
        "SELECT TRIM(SETTING_VALUE), TRIM(VALUE_SOURCE), TRIM(TAKES_EFFECT) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'STORAGE.CHECKSUM'",
    );
    assert_eq!(shown, Ok(vec!["TEST-CRC,DATABASE,CREATION".into()]));
}

/// Verifies: [DESIGN] RULES.md D30, D36. A database created with
/// encodings writes every file through them, so its rows' text is in none
/// of its files as written; it is read only with the encodings
/// registered, and recovered through them after a crash.
#[test]
fn a_database_created_with_encodings_writes_through_them() {
    let scratch = Scratch::new("creation-encodings");
    let dir = scratch.path("db");
    let registered = |db: &Database| {
        db.register_encoding(Box::new(RunLength)).unwrap();
        db.register_encoding(Box::new(Scramble)).unwrap();
    };
    let (crashed, _) = open(&dir, |db| {
        registered(db);
        db.set_setting("STORAGE.ENCODINGS", &text(" TEST RUN-LENGTH , test scramble")).unwrap();
    })
    .unwrap();
    assert_eq!(crashed.setting("STORAGE.ENCODINGS").unwrap().to_string(), "test run-length,test scramble");
    fill(&crashed);
    crashed.checkpoint().unwrap();
    let written = all_bytes(&dir);
    assert!(!written.windows(10).any(|w| w == b"plain text"), "no file holds the text as written");

    assert_eq!(open(&dir, |_| {}).err().map(|e| e.code), Some(Code::Api), "the encodings are not registered");
    let (db, opened) = open(&dir, registered).unwrap();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(rows(&db.session("A"), "SELECT S FROM T WHERE K = 7"), Ok(vec![format!("{:200}", "plain text 7")]));
    drop((db, crashed));
}

/// Verifies: [DESIGN] RULES.md D36. A setting fixed at creation is refused
/// once the database is created, by the host program and in SQL; given
/// again as it opens, it must be the one it was created with; a hash
/// function or encoding not registered is refused, and so is one
/// registered twice, and a page size not a power of two.
#[test]
fn settings_fixed_at_creation_stay_fixed() {
    let scratch = Scratch::new("creation-fixed");
    let dir = scratch.path("db");
    let (db, _) = open(&dir, |db| db.set_setting("STORAGE.PAGE_BYTES", &number(4096)).unwrap()).unwrap();
    assert_eq!(db.set_setting("STORAGE.PAGE_BYTES", &number(8192)).err().map(|e| e.code), Some(Code::Api));
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let refused = db.session("OWNER").run("SET DATABASE LOG.SEGMENT_BYTES = 8192").err().map(|e| e.code);
    assert_eq!(refused, Some(Code::SyntaxRule), "in SQL too, a Syntax Rule's");
    db.close().unwrap();
    drop(db);
    let given = |size: i128| open(&dir, |db| db.set_setting("STORAGE.PAGE_BYTES", &number(size)).unwrap());
    assert_eq!(given(8192).err().map(|e| e.code), Some(Code::Api), "created with 4096");
    let (db, opened) = given(4096).unwrap();
    assert_eq!(opened, Opened::Reopened);
    drop(db);

    let fresh = Database::new();
    assert_eq!(fresh.set_setting("STORAGE.CHECKSUM", &text("NOPE")).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(fresh.set_setting("STORAGE.ENCODINGS", &text("NOPE")).err().map(|e| e.code), Some(Code::Api));
    fresh.set_setting("STORAGE.CHECKSUM", &text("crc-64/nvme")).unwrap();
    assert_eq!(fresh.setting("STORAGE.CHECKSUM").unwrap().to_string(), "CRC-64/NVME", "as registered");
    fresh.register_encoding(Box::new(RunLength)).unwrap();
    assert_eq!(fresh.register_encoding(Box::new(RunLength)).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(fresh.register_hash_function(Box::new(Crc::new(CRC32_ISCSI).unwrap())).err().map(|e| e.code), Some(Code::Api));
    let scratch_bad = Scratch::new("creation-bad-page");
    let bad = open(&scratch_bad.path("db"), |db| db.set_setting("STORAGE.PAGE_BYTES", &number(5000)).unwrap());
    assert_eq!(bad.err().map(|e| e.code), Some(Code::Api), "not a power of two");
}

/// Verifies: [DESIGN] RULES.md D36, D38, D2521. The buffer pool is
/// STORAGE.POOL_BYTES given as the database opens, kept for the next; set
/// while it is open, it holds at once, growing and shrinking, and nothing
/// waits for a restart. A growth past the memory budget is refused
/// (SQLCODE -918) and leaves the setting as it was.
#[test]
fn the_pool_is_given_as_the_database_opens() {
    let scratch = Scratch::new("creation-pool");
    let dir = scratch.path("db");
    let pooled = |bytes: Option<i128>| {
        let db = Database::new();
        if let Some(n) = bytes {
            db.set_setting("STORAGE.POOL_BYTES", &number(n)).unwrap();
        }
        db.open_files(&os(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let db = pooled(Some(16 * 8192));
    assert_eq!(db.memory().unwrap().1, 16 * 8192);
    db.close().unwrap();
    drop(db);
    let db = pooled(None);
    assert_eq!(db.memory().unwrap().1, 16 * 8192, "kept");
    assert_eq!(rows(&db.session("X"), STARTED), Ok(vec!["131072,NULL,NO".to_owned()]));
    db.set_setting("STORAGE.POOL_BYTES", &number(24 * 8192)).unwrap();
    assert_eq!(db.memory().unwrap().1, 24 * 8192, "grown at once");
    assert_eq!(rows(&db.session("X"), STARTED), Ok(vec!["196608,NULL,NO".to_owned()]), "nothing waits");
    db.set_setting("STORAGE.POOL_BYTES", &number(8 * 8192)).unwrap();
    assert_eq!(db.memory().unwrap().1, 8 * 8192, "shrunk at once");
    let refused = db.set_setting("STORAGE.POOL_BYTES", &number(1_i64 << 40)).err().map(|e| e.code);
    assert_eq!(refused, Some(Code::Resources), "past the budget");
    assert_eq!(db.setting("STORAGE.POOL_BYTES").unwrap().to_string(), number(8 * 8192).to_string(), "as it was");
    db.set_setting("STORAGE.POOL_BYTES", &number(24 * 8192)).unwrap();
    db.close().unwrap();
    drop(db);
    assert_eq!(pooled(None).memory().unwrap().1, 24 * 8192);
}

/// Verifies: [DESIGN] RULES.md D36, D38. A database opened again takes
/// the MEMORY.BUDGET_BYTES given before it opens over the one it recorded,
/// so a pool above the budget it was made with is made in the one given;
/// a budget given below the pool refuses it.
#[test]
fn the_budget_given_as_the_database_opens_holds_its_pool() {
    let scratch = Scratch::new("creation-budget");
    let dir = scratch.path("db");
    let opened = |budget: i128, pool: i128| {
        let db = Database::new();
        db.set_setting("MEMORY.BUDGET_BYTES", &number(budget)).unwrap();
        db.set_setting("STORAGE.POOL_BYTES", &number(pool)).unwrap();
        db.open_files(&os(), &dir, &OpenOptions::default()).map(|_| db)
    };
    let made = opened(8 << 20, 4 << 20).unwrap();
    made.close().unwrap();
    drop(made);
    let db = opened(32 << 20, 16 << 20).unwrap();
    assert_eq!(db.memory().unwrap().1, 16 << 20, "in the budget given");
    db.close().unwrap();
    drop(db);
    assert_eq!(opened(8 << 20, 16 << 20).err().map(|e| e.code), Some(Code::Resources), "a budget below the pool");
}

/// STORAGE.POOL_BYTES as INFORMATION_SCHEMA.SETTINGS shows it. That is its
/// value, the one it started with, and whether the value waits for a
/// restart.
const STARTED: &str = "SELECT TRIM(SETTING_VALUE), COALESCE(TRIM(STARTED_VALUE), 'NULL'), IS_PENDING \
                       FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'STORAGE.POOL_BYTES'";

/// Verifies: [DESIGN] RULES.md D36, D38, D2521. A database kept in memory
/// makes its pool of STORAGE.POOL_BYTES with its first table; a change is
/// taken before and after, at once, and none waits.
#[test]
fn a_pool_in_memory_takes_a_change_at_once() {
    let db = Database::new();
    let s = db.session("X");
    db.set_setting("STORAGE.POOL_BYTES", &number(16 * 8192)).unwrap();
    assert_eq!(rows(&s, STARTED), Ok(vec!["131072,NULL,NO".to_owned()]), "no pool made");
    fill(&db);
    let made = db.memory().unwrap().1;
    db.set_setting("STORAGE.POOL_BYTES", &number(24 * 8192)).unwrap();
    assert_eq!(rows(&s, STARTED), Ok(vec!["196608,NULL,NO".to_owned()]), "taken at once");
    assert_eq!(db.memory().unwrap().1, made + 8 * 8192, "the pool made grown");
}

/// Verifies: [DESIGN] RULES.md D36. A database kept in memory, holding a
/// schema, is created in no directory. So it refuses a setting fixed at
/// creation, by the host program and in SQL, and its default again too.
/// One that holds nothing takes it, to be created in a directory with it.
/// Regression test (R-TEST-7). Without the fix a database in memory took
/// them and did nothing with them.
#[test]
fn a_database_in_memory_refuses_settings_fixed_at_creation() {
    let db = Database::new();
    db.set_setting("STORAGE.PAGE_BYTES", &number(4096)).unwrap();
    db.reset_setting("STORAGE.PAGE_BYTES").unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    fill(&db);
    let refused = db.set_setting("STORAGE.PAGE_BYTES", &number(4096)).unwrap_err();
    assert_eq!(refused.code, Code::Api);
    assert!(refused.msg.contains("a database kept in memory does not take it"), "{}", refused.msg);
    assert_eq!(db.reset_setting("LOG.SEGMENT_BYTES").err().map(|e| e.code), Some(Code::Api));
    let in_sql = db.session("OWNER").run("SET DATABASE STORAGE.CHECKSUM = 'CRC-64/NVME'").err().map(|e| e.code);
    assert_eq!(in_sql, Some(Code::SyntaxRule), "in SQL too, a Syntax Rule's");
    db.set_setting("STORAGE.POOL_BYTES", &number(16 * 8192)).unwrap();
}

/// Verifies: [DESIGN] RULES.md D298, D683. A buffer pool of more than half
/// the memory budget leaves an operator's grant half of what is left, so a
/// hash join of a right operand of tens of thousands of rows, a few
/// megabytes, holds it in memory, as it spills in the floor's work area.
/// Regression test (R-TEST-7). Without the fix grants kept half the whole
/// budget, so such a pool left every operator the floor, and the join
/// spilled.
#[test]
fn a_pool_of_most_of_the_budget_leaves_a_hash_join_room() {
    let scratch = Scratch::new("creation-grant");
    let db = Database::new();
    db.set_setting("MEMORY.BUDGET_BYTES", &number(160 << 20)).unwrap();
    db.set_setting("STORAGE.POOL_BYTES", &number(88 << 20)).unwrap();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let wide: Vec<String> = (1..=12).map(|n| format!("P{n}")).collect();
    let made = format!(
        "CREATE SCHEMA AUTHORIZATION X CREATE TABLE D (N INTEGER) CREATE TABLE A (K INTEGER) CREATE TABLE B (K INTEGER, {} BIGINT)",
        wide.join(" BIGINT, ")
    );
    db.schema(&made).unwrap();
    let s = db.session("X");
    s.run("INSERT INTO D VALUES (0), (1), (2), (3), (4), (5), (6), (7), (8), (9)").unwrap();
    let numbers = "SELECT A.N * 10000 + B.N * 1000 + C.N * 100 + D.N * 10 + E.N FROM D A, D B, D C, D D, D E";
    s.run(&format!("INSERT INTO B SELECT K{} FROM ({numbers}) AS T (K) WHERE K < 36000", ", K".repeat(12))).unwrap();
    s.run(&format!("INSERT INTO A {numbers}")).unwrap();
    s.run("SET EXECUTOR.DEGREE = 1").unwrap();
    let summed = wide.iter().map(|p| format!("B.{p}")).collect::<Vec<_>>().join(" + ");
    let joined = |name: &str| format!("SELECT COUNT(*) AS {name}, SUM({summed}) FROM A JOIN B ON A.K = B.K");
    let plan = s.physical_plan(&joined("HELD"), &turborel::params::Params::new()).unwrap();
    assert!(plan.contains("HashJoin") && !plan.contains("Parallel"), "{plan}");
    let all = vec![format!("36000,{}", 12_i64 * 35999 * 18000)];
    assert_eq!(rows(&s, &joined("HELD")), Ok(all.clone()));
    s.run(&format!("SET MEMORY.WORK_BYTES = {}", 4 << 20)).unwrap();
    assert_eq!(rows(&s, &joined("FLOOR")), Ok(all));
    let spilled = "SELECT BYTES_SPILLED > 0 FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS \
                   WHERE STATEMENT_TEXT LIKE 'SELECT COUNT (*) AS %' ORDER BY STATEMENT_TEXT";
    assert_eq!(rows(&db.session("OWNER"), spilled).unwrap(), ["TRUE", "FALSE"], "spilled at the floor, held as granted");
}
