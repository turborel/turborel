//! The specific name a routine or method specification of no SPECIFIC is
//! given, its name and its order of creation [ISO/IEC 9075-2:2023 §11.60
//! SR9s, §11.51 SR9b v] (UV102). The order is drawn from the database's
//! counter of epochs as the statement runs, apart from its transaction,
//! and logged with it (RULES.md D3410). So a name never changes once given,
//! in its own transaction or after, no two transactions are given one
//! number, a number a transaction rolled back is skipped, and a restart
//! and a replica give the names the statements gave (RULES.md D3411). A
//! record logged before the orders were drawn numbers its routines as
//! then (RULES.md D3412).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use turborel::db::{Database, OpenOptions, Session, Standby};
use turborel::log::record::{Change, Record};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::txn::NO_TRANSACTION;
use turborel::value::datetime::Now;
use turborel::value::{Decimal, Value};

use crate::common::texts::texts;
use crate::common::{Rng, Scratch, after_crash};

/// The procedure session A defines.
const PA: &str = "CREATE PROCEDURE PA (IN A INTEGER) READS SQL DATA SELECT A INTO A FROM (VALUES 1) AS ONE (X)";
/// The procedure session B defines.
const QB: &str = "CREATE PROCEDURE QB (IN A INTEGER) READS SQL DATA SELECT A INTO A FROM (VALUES 1) AS ONE (X)";

/// What one transaction of `define` makes, a routine or method
/// specification of each kind that is given a specific name of no
/// SPECIFIC. They are a function, a procedure, a structured type's and a
/// distinct type's method specifications, a module's routine, a method
/// specification ALTER TYPE adds, and a method's body.
const MINE: [&str; 7] = [
    "CREATE FUNCTION F (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X",
    PA,
    "CREATE TYPE PT AS (X INTEGER) NOT FINAL METHOD TWICE () RETURNS INTEGER CONTAINS SQL",
    "CREATE TYPE DT AS INTEGER FINAL METHOD HALF () RETURNS INTEGER CONTAINS SQL",
    "CREATE MODULE MA FUNCTION MODULAR () RETURNS INTEGER CONTAINS SQL RETURN 1; END MODULE",
    "ALTER TYPE PT ADD METHOD THRICE () RETURNS INTEGER CONTAINS SQL",
    "CREATE METHOD TWICE () RETURNS INTEGER FOR PT RETURN SELF.X * 2",
];

/// What the other transaction of `define` makes, as it overlaps the first.
const THEIRS: [&str; 3] = [
    "CREATE FUNCTION G (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X",
    QB,
    "CREATE TYPE QT AS (Y INTEGER) NOT FINAL METHOD TWICE () RETURNS INTEGER CONTAINS SQL",
];

/// A `<schema definition>` of the other transaction, of a type's method
/// specification and a function.
const LIB: &str = "CREATE SCHEMA LIB AUTHORIZATION ANN \
                   CREATE TYPE LT AS (Z INTEGER) NOT FINAL METHOD M () RETURNS INTEGER CONTAINS SQL \
                   CREATE FUNCTION H (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X";

/// A database of schema ANN.
fn annex() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    db
}

/// A procedure `name` of one IN parameter, of no SPECIFIC.
fn procedure(name: &str) -> String {
    format!("CREATE PROCEDURE {name} (IN A INTEGER) READS SQL DATA SELECT A INTO A FROM (VALUES 1) AS ONE (X)")
}

/// The specific name of routine `name` of schema ANN, as `s` sees it.
fn specific_of(s: &Session, name: &str) -> String {
    let found = texts(
        s,
        &format!("SELECT SPECIFIC_NAME FROM INFORMATION_SCHEMA.ROUTINES WHERE ROUTINE_SCHEMA = 'ANN' AND ROUTINE_NAME = '{name}'"),
    );
    assert_eq!(found.len(), 1, "{name}: {found:?}");
    found[0].clone()
}

/// The specific name a CALL of procedure `name`, prepared in `s`, names.
fn prepared_of(s: &Session, name: &str) -> String {
    s.prepare(&format!("CALL {name}(?)")).unwrap().procedure().unwrap().ident.clone()
}

/// The order of creation a generated specific name ends in.
fn number(specific: &str) -> u64 {
    specific.rsplit('_').next().and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{specific} ends in no number"))
}

/// The routines and method specifications of schemas ANN and LIB, each as
/// its name and specific name, as `s` sees them.
fn names(s: &Session) -> Vec<String> {
    let mut all = texts(
        s,
        "SELECT ROUTINE_NAME, SPECIFIC_NAME FROM INFORMATION_SCHEMA.ROUTINES WHERE ROUTINE_SCHEMA IN ('ANN', 'LIB') ORDER BY 1, 2",
    );
    all.extend(texts(
        s,
        "SELECT METHOD_NAME, SPECIFIC_NAME FROM INFORMATION_SCHEMA.METHOD_SPECIFICATIONS \
         WHERE SPECIFIC_SCHEMA IN ('ANN', 'LIB') ORDER BY 1, 2",
    ));
    all
}

/// The greatest order of creation among `names`, of those of a generated
/// specific name.
fn highest(names: &[String]) -> u64 {
    names.iter().filter_map(|n| n.rsplit('_').next()?.parse::<u64>().ok()).max().unwrap_or(0)
}

/// What `define` made, the specific names as they were made, and the
/// number a transaction rolled back took.
struct Made {
    seen: Vec<String>,
    gone: u64,
}

/// Defines schema ANN and, in two overlapping transactions, the routines
/// and method specifications of `MINE` and of `THEIRS` and `LIB`, the
/// second committing first. Each of the first's names stays as it was
/// given, in its own transaction as the second commits and after it
/// commits. Then a third transaction makes a function, the last number
/// taken, and rolls back.
fn define(db: &Database) -> Made {
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let (a, b, c) = (db.session("ANN"), db.session("ANN"), db.session("ANN"));
    for sql in MINE {
        a.run(sql).unwrap();
    }
    let mine = names(&a);
    for sql in THEIRS {
        b.run(sql).unwrap();
    }
    b.direct(LIB).unwrap();
    let theirs = names(&b);
    b.commit().unwrap();
    let after = names(&a);
    assert!(mine.iter().all(|n| after.contains(n)), "renumbered in its own transaction: {mine:?} became {after:?}");
    a.commit().unwrap();
    c.run("CREATE FUNCTION GONE () RETURNS INTEGER CONTAINS SQL RETURN 0").unwrap();
    let gone = number(&specific_of(&c, "GONE"));
    c.rollback().unwrap();
    let seen = names(&db.session("ANN"));
    assert!(mine.iter().chain(&theirs).all(|n| seen.contains(n)), "renumbered as it committed: {mine:?}, {theirs:?} became {seen:?}");
    assert!(gone > highest(&seen), "the last number taken");
    Made { seen, gone }
}

/// The function `name` defined in a session of ANN and committed. Gives
/// its order of creation.
fn later(db: &Database, name: &str) -> u64 {
    let s = db.session("ANN");
    s.run(&format!("CREATE FUNCTION {name} () RETURNS INTEGER CONTAINS SQL RETURN 1")).unwrap();
    let n = number(&specific_of(&s, name));
    s.commit().unwrap();
    n
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.60 SR9s] (UV102); [DESIGN] RULES.md
/// D3410, D3411. Two sessions of schema ANN. A defines PA
/// and prepares a CALL of it, which names PA's specific name, as ROUTINES
/// does. B defines QB and commits. A's ROUTINES, a CALL prepared again and
/// the one prepared before all name what they named, B's routine has
/// another number, and the CALL prepared before runs. Once A commits, B
/// sees the same name.
///
/// Regression test (R-TEST-7). Without the fix B's routine took A's
/// number and A's was renumbered within its own transaction.
#[test]
fn a_prepared_call_names_its_procedure_as_another_commits() {
    let db = annex();
    let (a, b) = (db.session("ANN"), db.session("ANN"));
    a.run(PA).unwrap();
    let prepared = a.prepare("CALL PA(?)").unwrap();
    let named = prepared.procedure().unwrap().ident.clone();
    assert_eq!(specific_of(&a, "PA"), named);
    b.run(QB).unwrap();
    b.commit().unwrap();
    assert_ne!(number(&specific_of(&b, "QB")), number(&named), "never A's number");
    assert_eq!(specific_of(&a, "PA"), named, "ROUTINES after B commits");
    assert_eq!(prepared_of(&a, "PA"), named, "a CALL prepared again");
    assert_eq!(prepared.procedure().map(|p| p.ident.as_str()), Some(named.as_str()), "the CALL prepared before");
    a.execute_prepared(&prepared, &[Value::Exact(Decimal::new(5, 0))]).unwrap();
    a.commit().unwrap();
    assert_eq!(specific_of(&b, "PA"), named, "B's view once A commits");
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.60 SR9s, §11.51 SR9b v] (UV102);
/// [DESIGN] RULES.md D3410, D3411. A function, a procedure, method
/// specifications of a structured and a distinct type, a module's routine,
/// a method specification added by ALTER TYPE and a method's body, made
/// in a transaction another overlaps and commits before, and the other's,
/// a `<schema definition>`'s among them, keep their names. A number a
/// transaction rolled back took is skipped, and the next is past it.
///
/// Regression test (R-TEST-7). Without the fix the first transaction's
/// names were renumbered as the second committed, and the number rolled
/// back was given again.
#[test]
fn every_kind_keeps_its_name_and_skips_what_rolled_back() {
    let db = Database::new();
    let made = define(&db);
    assert_eq!(names(&db.session("ANN")), made.seen);
    assert!(later(&db, "ONWARD") > made.gone, "the number rolled back skipped");
}

/// Verifies: [DESIGN] RULES.md D3410, D3411. Eight sessions of one schema,
/// driven in an order a seeded generator picks, define procedures, read
/// their specific names, prepare CALLs of them, and commit or roll back.
/// No name changes within its transaction or as it commits, a prepared
/// CALL names what ROUTINES does, and no two routines, committed or
/// rolled back, share a number.
///
/// Regression test (R-TEST-7). Without the fix two open transactions took
/// one number, and one was renumbered as the other committed.
#[test]
fn interleaved_workers_never_renumber_nor_share_a_number() {
    let db = annex();
    let mut workers: Vec<(Session, Vec<(String, String)>)> = (0..8_u8).map(|_| (db.session("ANN"), Vec::new())).collect();
    let (mut rng, mut committed, mut numbers) = (Rng::new(114), Vec::new(), BTreeSet::new());
    for step in 0..600_u32 {
        let (s, open) = &mut workers[rng.below(8)];
        match rng.below(10) {
            0..=4 => {
                let name = format!("R{step}");
                s.run(&procedure(&name)).unwrap();
                let specific = specific_of(s, &name);
                assert!(numbers.insert(number(&specific)), "{specific} shares its number");
                open.push((name, specific));
            }
            5..=8 => {
                for (name, specific) in open.iter() {
                    assert_eq!(&specific_of(s, name), specific, "renumbered in its own transaction");
                    assert_eq!(&prepared_of(s, name), specific, "a CALL prepared");
                }
                if rng.chance(50) {
                    s.commit().unwrap();
                    committed.append(open);
                }
            }
            _ => {
                s.rollback().unwrap();
                open.clear();
            }
        }
    }
    let reader = db.session("ANN");
    for (name, specific) in &committed {
        assert_eq!(&specific_of(&reader, name), specific, "renumbered as it committed");
    }
}

/// Forty procedures defined by session `t` of `db`, each read, prepared,
/// read again after the thread yields, and committed or rolled back as a
/// generator seeded by `t` says. Gives their orders of creation.
fn worker(db: &Database, t: u64) -> Vec<u64> {
    let (s, mut rng) = (db.session("ANN"), Rng::new(t.wrapping_add(1)));
    let mut given = Vec::new();
    for i in 0..40_u32 {
        let name = format!("W{t}_{i}");
        s.run(&procedure(&name)).unwrap();
        let specific = specific_of(&s, &name);
        assert_eq!(prepared_of(&s, &name), specific, "a CALL prepared");
        thread::yield_now();
        assert_eq!(specific_of(&s, &name), specific, "renumbered in its own transaction");
        given.push(number(&specific));
        let ended = if rng.chance(50) { s.commit() } else { s.rollback() };
        ended.unwrap();
    }
    given
}

/// Verifies: [DESIGN] RULES.md D3410, D3411. Eight sessions on threads of
/// their own define procedures at once, each committed or rolled back. No
/// name changes within its transaction, and no two share a number.
#[test]
fn concurrent_workers_never_share_a_number() {
    let db = annex();
    let given: Vec<u64> = thread::scope(|scope| {
        let db = &db;
        let workers: Vec<_> = (0..8_u64).map(|t| scope.spawn(move || worker(db, t))).collect();
        workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    let distinct: BTreeSet<u64> = given.iter().copied().collect();
    assert_eq!(distinct.len(), given.len(), "a number given twice");
}

/// The database in directory `dir`, opened as after a crash.
fn opened(dir: &Path) -> Database {
    let db = Database::new();
    db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D3411, D25, D62. The specific names are the
/// same read from the checkpoint's image after a clean close and replayed
/// from the log after a crash. The counter goes on past every number
/// given, the one rolled back among them, as the image keeps it.
#[test]
fn names_survive_restarts_and_numbers_go_on() {
    let scratch = Scratch::new("specific-names");
    let dir = scratch.path("db");
    let made = {
        let db = opened(&dir);
        let made = define(&db);
        db.checkpoint().unwrap();
        db.close().unwrap();
        made
    };
    let next = {
        let db = opened(&dir);
        assert_eq!(names(&db.session("ANN")), made.seen, "read from the checkpoint's image");
        later(&db, "ONWARD")
        // Left without a close, as a crash leaves it.
    };
    assert!(next > made.gone, "past the number rolled back");
    let db = opened(&dir);
    let replayed = names(&db.session("ANN"));
    assert!(made.seen.iter().all(|n| replayed.contains(n)), "replayed from the log: {replayed:?}");
    assert_eq!(number(&specific_of(&db.session("ANN"), "ONWARD")), next);
    assert!(later(&db, "BEYOND") > next);
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D3411, D57. A standby replaying its
/// primary's log shows the specific names the primary's statements gave.
/// Promoted, it numbers on past every one it replayed.
#[test]
fn a_standby_shows_its_primarys_names() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let made = define(&primary);
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    assert_eq!(names(&standby.session("ANN")), made.seen);
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    assert!(later(&standby, "FAILED_OVER") > highest(&made.seen));
}

/// A record of `sql`, a schema statement of transaction `tx` by ANN, its
/// epochs `epochs`, numbering its routines if `numbered`.
fn defined(tx: u64, sql: &str, (epochs, numbered): (&[u64], bool)) -> Vec<u8> {
    let (auth, schema, now) = ("ANN".to_owned(), "ANN".to_owned(), Now::default());
    let epochs = epochs.to_vec();
    Record {
        tx,
        change: Change::Defined {
            auth,
            role: None,
            schema,
            now,
            sql: sql.into(),
            placed: None,
            epochs,
            typed: false,
            numbered,
            tags: vec![],
        },
    }
    .encode()
}

/// Verifies: [DESIGN] RULES.md D3412. A schema statement's record logged
/// before the orders of creation were drawn, its flags clearing the bit,
/// numbers its routine one past the catalog's routines, as it was numbered
/// then, and the counter moves past it. One of the bit set takes the order
/// it logged.
#[test]
fn an_older_record_numbers_its_routine_as_then() {
    let log = MemoryLog::new();
    let schema = Change::Schema {
        sql: "CREATE SCHEMA AUTHORIZATION ANN".into(),
        owner: "ANN".into(),
        engines: Vec::new(),
        now: Now::default(),
        epochs: Vec::new(),
        typed: false,
        numbered: false,
        tags: Vec::new(),
    };
    log.append(&Record { tx: NO_TRANSACTION, change: schema }.encode()).unwrap();
    let function = |name: &str| format!("CREATE FUNCTION {name} () RETURNS INTEGER CONTAINS SQL RETURN 1");
    let records = [(function("OLD"), (&[][..], false)), (function("KEPT"), (&[9_u64][..], true)), (function("OLDER"), (&[][..], false))];
    for (i, (sql, epochs)) in records.into_iter().enumerate() {
        let tx = u64::try_from(i).unwrap() + 2;
        log.append(&defined(tx, &sql, epochs)).unwrap();
        log.append(&Record { tx, change: Change::Commit { at: tx, wall: 0, floor: 0, global: 0 } }.encode()).unwrap();
    }
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    let s = standby.session("ANN");
    assert_eq!([specific_of(&s, "OLD"), specific_of(&s, "KEPT"), specific_of(&s, "OLDER")], ["OLD_1", "KEPT_9", "OLDER_10"]);
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(later(&standby, "NEW"), 11, "past the order of the older record");
}
