//! Turborel's own histories, checked at every isolation level
//! [ISO/IEC 9075-2:2023 §4.43.4, Table 11] (RULES.md D29, D1889). The
//! workloads run through SQL in sessions of one database, interleaved
//! statement by statement as the seed picks, on one thread, so no
//! session waits on another and a run is made again from its seed. A
//! statement or commit refused with SQLCODE -911 rolls its transaction
//! back. Any other failure fails the test.

use std::collections::BTreeMap;

use turborel::db::{Database, Session};
use turborel::error::{Code, SqlError};
use turborel::txn::LockWait;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Checked, Key, Level, Outcome, Refused, Store, Value, check, run};

/// A database of registers `R (K, V, A)`, `V` the value written and `A`
/// its amount, and lists `L (K, V)`, `V` the elements each followed by a
/// comma.
struct Engine {
    db: Database,
    sessions: BTreeMap<u64, Session>,
}

/// The most characters a list's text holds.
const LIST_TEXT: u32 = 32_767;

impl Engine {
    /// A database holding every key of `workload` before any write.
    fn new(workload: &Workload) -> Engine {
        let db = Database::new();
        db.set_lock_wait(LockWait::NoWait).unwrap();
        let tables = format!(
            "CREATE SCHEMA AUTHORIZATION A \
             CREATE TABLE R (K BIGINT NOT NULL PRIMARY KEY, V BIGINT, A BIGINT NOT NULL) \
             CREATE TABLE L (K BIGINT NOT NULL PRIMARY KEY, V VARCHAR({LIST_TEXT}) NOT NULL)"
        );
        db.schema(&tables).unwrap();
        let s = db.session("A");
        for (key, amount) in workload.initial() {
            s.run(&format!("INSERT INTO R VALUES ({key}, NULL, {amount})")).unwrap();
            s.run(&format!("INSERT INTO L VALUES ({key}, '')")).unwrap();
        }
        s.commit().unwrap();
        Engine { db, sessions: BTreeMap::new() }
    }

    /// Session `session`.
    fn session(&mut self, session: u64) -> &Session {
        self.sessions.entry(session).or_insert_with(|| self.db.session("A"))
    }

    /// The one row of `query` in `session`, each value as text, or none
    /// for a null.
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

/// A refusal, if `e` is a conflict (SQLCODE -911). Anything else fails the
/// test, as no other failure is expected of these statements.
fn refused(e: &SqlError) -> Refused {
    assert_eq!(e.code, Code::Conflict, "an unexpected failure: {e:?}");
    Refused(e.to_string())
}

impl Store for Engine {
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused> {
        self.change(session, &format!("SET TRANSACTION ISOLATION LEVEL {}", level.sql()))
    }

    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused> {
        let row = self.row(session, &format!("SELECT V, A FROM R WHERE K = {key}"))?;
        let value = row[0].as_ref().map(|v| v.parse().unwrap());
        Ok((value, row[1].as_ref().unwrap().parse().unwrap()))
    }

    fn write(&mut self, session: u64, key: Key, (value, amount): (Value, i64)) -> Result<(), Refused> {
        self.change(session, &format!("UPDATE R SET V = {value}, A = {amount} WHERE K = {key}"))
    }

    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused> {
        let row = self.row(session, &format!("SELECT V FROM L WHERE K = {key}"))?;
        let text = row[0].clone().unwrap();
        Ok(text.split(',').filter(|e| !e.is_empty()).map(|e| e.parse().unwrap()).collect())
    }

    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused> {
        self.change(session, &format!("UPDATE L SET V = V || '{element},' WHERE K = {key}"))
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

/// The workloads, of a few keys so transactions meet.
fn workloads() -> [Workload; 3] {
    [Workload::ListAppend { keys: 4 }, Workload::Register { keys: 4 }, Workload::Bank { accounts: 4, each: 100 }]
}

/// Runs `workload` at `level` from `seed` in `sessions` sessions. READ
/// UNCOMMITTED is READ ONLY (RULES.md D29), so its writers run at READ
/// COMMITTED.
fn engine_run(workload: &Workload, level: Level, (sessions, txns): (u64, u64), seed: u64) -> Checked {
    let writers = level.max(Level::ReadCommitted);
    let spec = Spec { workload: workload.clone(), sessions, txns, writers, readers: level, rollbacks: 50 };
    let history = run(&mut Engine::new(workload), &spec, seed);
    let checked = check(&history);
    assert!(
        checked.forbidden.is_empty(),
        "{workload:?} at {level:?}, seed {seed}:\n{}\nthe history: {:#?}",
        checked.report(),
        history.txns
    );
    checked
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] Turborel shows no
/// phenomenon a level excludes. List-append, bank and register histories
/// of concurrent sessions at each level, over several seeds, hold no G0,
/// none of G1 from READ COMMITTED up, no G-single and no wrong bank total
/// from REPEATABLE READ up, and no G2 at SERIALIZABLE (RULES.md D1886,
/// D1889).
#[test]
fn turborel_shows_nothing_a_level_excludes() {
    for workload in workloads() {
        for level in Level::ALL {
            for seed in 0..3 {
                let checked = engine_run(&workload, level, (4, 300), seed);
                assert!(checked.committed > 100, "{workload:?} at {level:?}: {} committed", checked.committed);
            }
        }
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11, NOTE 98] With more
/// sessions than keys, so nearly every transaction meets another,
/// Turborel's SERIALIZABLE histories are serializable, and its REPEATABLE
/// READ ones hold no G-single, of every workload.
#[test]
fn turborel_stays_serializable_under_contention() {
    for workload in [Workload::ListAppend { keys: 3 }, Workload::Register { keys: 3 }, Workload::Bank { accounts: 3, each: 100 }] {
        for level in [Level::RepeatableRead, Level::Serializable] {
            engine_run(&workload, level, (8, 600), 11);
        }
    }
}
