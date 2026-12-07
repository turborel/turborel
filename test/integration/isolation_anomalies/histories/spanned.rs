//! Turborel's histories over the ranges of a spanning database, its
//! tables held with a UNIQUE key and a foreign key over the ranges
//! (RULES.md D3773 to D3775, D3784, D3785). The workloads of `engine.rs`
//! run in sessions of range 1's node, three ranges in this process. The
//! registers' table R spans ranges 1 and 2 and each write sets its UNIQUE
//! column U, whose entries lie on range 2, so every register write moves
//! an entry. The lists' table L spans ranges 2 and 3 and each append sets
//! its column referencing R, so every append checks its parent on the
//! range holding it. The histories must stay serializable, and the
//! entries must still refuse a duplicate at the end.

use std::collections::BTreeMap;
use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, Session};
use turborel::error::{Code, SqlError};
use turborel::log::MemoryLog;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::txn::LockWait;
use turborel::value::{Decimal, Value as SqlValue};
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Key, Level, Outcome, Refused, Store, Value, check, run};
use turborel_test_support::spans::LocalRanges;

use crate::common::rows;

/// The registers, their UNIQUE column U, and the lists, whose R
/// references the register of their key.
const DEFINITIONS: [&str; 2] = [
    "CREATE TABLE R (K BIGINT NOT NULL PRIMARY KEY, V BIGINT, A BIGINT NOT NULL, U BIGINT UNIQUE)",
    "CREATE TABLE L (K BIGINT NOT NULL PRIMARY KEY, V VARCHAR(32767) NOT NULL, R BIGINT REFERENCES R)",
];

/// The keys below which a table's rows lie on its lower range.
const SPLIT: i128 = 2;

/// The register writes' U of a key, `V * KEYS + K`, which no two keys
/// share, so the constraint refuses none and moves an entry each write.
const KEYS: u64 = 8;

/// A refusal, if `e` is a serialization failure, as `engine.rs` takes
/// one.
fn refused(e: &SqlError) -> Refused {
    assert!(e.code == Code::Conflict || e.sqlstate().as_str().starts_with("40"), "an unexpected failure: {e:?}");
    Refused(e.to_string())
}

fn int(n: i128) -> SqlValue {
    SqlValue::Exact(Decimal::new(n, 0))
}

/// Range `range`'s bounds, from `low` up to `high`, between `next`.
fn bounds(range: u64, (low, high): (Vec<u8>, Option<Vec<u8>>), next: (u64, u64)) -> Bounds {
    Bounds::serving(range, Interval { low, high }, next)
}

/// Three ranges of a spanning database, sessions of range 1's.
struct Spanned {
    dbs: [Database; 3],
    _ranges: Arc<LocalRanges>,
    sessions: BTreeMap<u64, Session>,
}

impl Spanned {
    /// Three ranges holding every key of `workload`: range 1 the
    /// registers below `SPLIT`, range 2 the rest, the entries of U and the
    /// lists below `SPLIT`, and range 3 the rest of the lists.
    fn new(workload: &Workload) -> Spanned {
        let dbs: [Database; 3] = std::array::from_fn(|_| {
            let db = Database::new();
            db.set_log(Arc::new(MemoryLog::new())).unwrap();
            db.set_lock_wait(LockWait::NoWait).unwrap();
            db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
            db
        });
        let ranges = LocalRanges::new(1);
        ranges.hold(2, &dbs[1]);
        ranges.hold(3, &dbs[2]);
        let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
        dbs[0].set_ranger(Some(given)).unwrap();
        let (first, second) = (vec![1], vec![2]);
        dbs[0].set_span_bounds(bounds(1, (Vec::new(), Some(first.clone())), (0, 2))).unwrap();
        dbs[1].set_span_bounds(bounds(2, (first, Some(second.clone())), (1, 3))).unwrap();
        dbs[2].set_span_bounds(bounds(3, (second, None), (2, 0))).unwrap();
        let s = dbs[0].session("A");
        for sql in DEFINITIONS {
            s.run(sql).unwrap();
        }
        s.commit().unwrap();
        let key = |table: &str| dbs[0].span_key(&QualifiedName { auth: "A".into(), ident: table.into() }, &[int(SPLIT)]).unwrap();
        let (r, l) = (key("R"), key("L"));
        dbs[0].set_span_bounds(bounds(1, (Vec::new(), Some(r.clone())), (0, 2))).unwrap();
        dbs[1].set_span_bounds(bounds(2, (r, Some(l.clone())), (1, 3))).unwrap();
        dbs[2].set_span_bounds(bounds(3, (l, None), (2, 0))).unwrap();
        assert!(workload.keys().iter().all(|&k| k < KEYS));
        for (key, amount) in workload.initial() {
            s.run(&format!("INSERT INTO R VALUES ({key}, NULL, {amount}, NULL)")).unwrap();
            s.run(&format!("INSERT INTO L VALUES ({key}, '', {key})")).unwrap();
        }
        s.commit().unwrap();
        Spanned { dbs, _ranges: ranges, sessions: BTreeMap::new() }
    }

    /// Session `session`.
    fn session(&mut self, session: u64) -> &Session {
        self.sessions.entry(session).or_insert_with(|| self.dbs[0].session("A"))
    }

    /// The one row of `query` in `session`, each value as text.
    fn row(&mut self, session: u64, query: &str) -> Result<Vec<Option<String>>, Refused> {
        let mut cursor = self.session(session).open_cursor(query).map_err(|e| refused(&e))?;
        let row = cursor.fetch().map_err(|e| refused(&e))?.unwrap_or_else(|| panic!("no row: {query}"));
        Ok(row.iter().map(|v| (!v.is_null()).then(|| v.to_string().trim().to_owned())).collect())
    }

    /// Runs `sql` in `session`.
    fn change(&mut self, session: u64, sql: &str) -> Result<(), Refused> {
        self.session(session).run(sql).map(drop).map_err(|e| refused(&e))
    }
}

impl Store for Spanned {
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused> {
        self.change(session, &format!("SET TRANSACTION ISOLATION LEVEL {}", level.sql()))
    }

    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused> {
        let row = self.row(session, &format!("SELECT V, A FROM R WHERE K = {key}"))?;
        let value = row[0].as_ref().map(|v| v.parse().unwrap());
        Ok((value, row[1].as_ref().unwrap().parse().unwrap()))
    }

    fn write(&mut self, session: u64, key: Key, (value, amount): (Value, i64)) -> Result<(), Refused> {
        self.change(session, &format!("UPDATE R SET V = {value}, A = {amount}, U = {value} * {KEYS} + K WHERE K = {key}"))
    }

    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused> {
        let row = self.row(session, &format!("SELECT V FROM L WHERE K = {key}"))?;
        let text = row[0].clone().unwrap();
        Ok(text.split(',').filter(|e| !e.is_empty()).map(|e| e.parse().unwrap()).collect())
    }

    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused> {
        self.change(session, &format!("UPDATE L SET V = V || '{element},', R = K WHERE K = {key}"))
    }

    fn commit(&mut self, session: u64) -> Outcome {
        match self.session(session).commit() {
            Ok(()) => Outcome::Committed,
            Err(e) => {
                refused(&e);
                Outcome::Aborted
            }
        }
    }

    fn abort(&mut self, session: u64) {
        self.session(session).rollback().unwrap();
    }
}

/// Runs `workload` at SERIALIZABLE from `seed` over the ranges, checks
/// its history, and has a register of the other range take each U a
/// register holds, which its entry must refuse.
fn spanned_run(workload: &Workload, seed: u64) {
    let spec = Spec {
        workload: workload.clone(),
        sessions: 4,
        txns: 150,
        writers: Level::Serializable,
        readers: Level::Serializable,
        rollbacks: 50,
    };
    let mut store = Spanned::new(workload);
    let history = run(&mut store, &spec, seed);
    let checked = check(&history);
    assert!(checked.forbidden.is_empty(), "{workload:?}, seed {seed}:\n{}\nthe history: {:#?}", checked.report(), history.txns);
    assert!(checked.committed > 0, "{workload:?}, seed {seed}: nothing committed");
    let s = store.dbs[0].session("A");
    let taken = rows(&s, "SELECT K, U FROM R WHERE U IS NOT NULL ORDER BY K").unwrap();
    assert!(!taken.is_empty() || !matches!(workload, Workload::Register { .. }), "{workload:?}, seed {seed}: no register written");
    for held in taken {
        let (k, u) = held.split_once(',').unwrap();
        let other = if k.parse::<i128>().unwrap() < SPLIT { SPLIT } else { 0 };
        let duplicate = s.run(&format!("UPDATE R SET U = {u} WHERE K = {other}"));
        assert_eq!(duplicate.err().map(|e| e.code), Some(Code::Constraint), "{workload:?}, seed {seed}: a duplicate U taken");
    }
    s.rollback().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3784, D3785, D3774, D3775 (the
/// serializability of statements over ranges with constraints held
/// there). List-append, bank and register histories at SERIALIZABLE in
/// sessions of one range, the registers' rows on two ranges and the
/// entries of their UNIQUE column moved by every write, the lists' rows
/// on two more and each append checking the register it references where
/// it lies, hold no G0, G1 or G2 and no wrong bank total. After each,
/// every U a register holds is refused to a register of the other range
/// with SQLCODE -201, and a register history leaves some.
#[test]
fn histories_over_ranges_with_constraints_stay_serializable() {
    for workload in [Workload::ListAppend { keys: 4 }, Workload::Register { keys: 4 }, Workload::Bank { accounts: 4, each: 100 }] {
        spanned_run(&workload, 1);
    }
}
