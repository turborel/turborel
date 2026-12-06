//! Turborel's histories with each transaction committed as a branch of a
//! transaction over ranges, under crashes (RULES.md D3776, D3777). The
//! workloads of `engine.rs` run in sessions of one database kept in a
//! directory. Each commit prepares its transaction as a branch, and a
//! coordinator of the test decides it, at once or a few transactions
//! later, so branches stay prepared while other transactions run beside
//! them. Every few transactions the database crashes and is opened
//! again from its files. The branches it held prepared are kept again and
//! decided as before. The transactions open in other sessions at the
//! crash are lost, and roll back. The histories must stay serializable.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use turborel::db::{Database, OpenOptions, Session};
use turborel::error::{Code, SqlError};
use turborel::txn::LockWait;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Key, Level, Outcome, Refused, Store, Value, check, run};

use crate::common::{Scratch, after_crash};

/// A branch prepared and not yet decided: its name, the global timestamp
/// it commits at, and whether it commits or rolls back.
type Pending = (Vec<u8>, u64, bool);

/// A database whose commits are branches over ranges, crashed now and
/// then. It holds registers `R (K, V, A)` and lists `L (K, V)` as
/// `engine.rs`'s does.
struct Branched {
    dir: PathBuf,
    db: Database,
    sessions: BTreeMap<u64, Session>,
    /// The sessions with a transaction begun and not ended.
    begun: BTreeSet<u64>,
    /// The sessions whose transaction a crash took.
    lost: BTreeSet<u64>,
    /// The branches prepared and not yet decided, in the order they
    /// prepared.
    pending: VecDeque<Pending>,
    /// The databases crashed, left as a crash leaves them until the end.
    crashed: Vec<(Database, BTreeMap<u64, Session>)>,
    /// The commits asked for so far.
    commits: u64,
    /// The transactions ended so far, committed or rolled back.
    ends: u64,
    /// The last hybrid time a branch prepared at.
    time: u64,
    /// The crashes so far.
    crashes: u64,
    /// The branches the last crash left kept again and not yet decided.
    kept: Vec<Vec<u8>>,
    /// The transactions ended since the last crash.
    since: u64,
    /// The most transactions ended after a crash before every branch it
    /// left was decided.
    longest: u64,
    /// Whether a transaction committed since the last crash's branches
    /// were all decided.
    resumed: bool,
    /// The crashes after which no transaction committed between the
    /// deciding of their branches and the next crash.
    stalled: u64,
}

/// The transactions ended after a crash by which every branch it left
/// kept again is decided. As each transaction ends the coordinator
/// decides the oldest branches until no more stay pending than the ends
/// so far leave over a multiple of four, so one of any four ends in a row
/// decides every branch pending. It decides as the transactions run, not
/// as they commit, as a branch kept again asks its anchor whatever else
/// runs; until then the branch holds its tables' locks, and every writer
/// of them is refused.
const DECIDED_WITHIN: u64 = 4;

/// The transactions ended between two crashes, at least. The database
/// crashes at the first commit past them, so it crashes as often however
/// few transactions commit.
const CRASH_EVERY: u64 = 13;

/// The database in `dir`, opened as after a crash.
fn opened(dir: &Path) -> Database {
    let db = Database::new();
    db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    db.set_lock_wait(LockWait::NoWait).unwrap();
    db
}

/// A refusal, if `e` is a conflict (SQLCODE -911), as `engine.rs` takes
/// one.
fn refused(e: &SqlError) -> Refused {
    assert_eq!(e.code, Code::Conflict, "an unexpected failure: {e:?}");
    Refused(e.to_string())
}

impl Branched {
    /// A database in `scratch` holding every key of `workload`.
    fn new(scratch: &Scratch, workload: &Workload) -> Branched {
        let dir = scratch.path("db");
        let db = opened(&dir);
        db.schema(
            "CREATE SCHEMA AUTHORIZATION A \
             CREATE TABLE R (K BIGINT NOT NULL PRIMARY KEY, V BIGINT, A BIGINT NOT NULL) \
             CREATE TABLE L (K BIGINT NOT NULL PRIMARY KEY, V VARCHAR(32767) NOT NULL)",
        )
        .unwrap();
        let s = db.session("A");
        for (key, amount) in workload.initial() {
            s.run(&format!("INSERT INTO R VALUES ({key}, NULL, {amount})")).unwrap();
            s.run(&format!("INSERT INTO L VALUES ({key}, '')")).unwrap();
        }
        s.commit().unwrap();
        drop(s);
        Branched {
            dir,
            db,
            sessions: BTreeMap::new(),
            begun: BTreeSet::new(),
            lost: BTreeSet::new(),
            pending: VecDeque::new(),
            crashed: Vec::new(),
            commits: 0,
            ends: 0,
            time: 0,
            crashes: 0,
            kept: Vec::new(),
            since: 0,
            longest: 0,
            resumed: true,
            stalled: 0,
        }
    }

    /// Session `session`.
    fn session(&mut self, session: u64) -> &Session {
        self.sessions.entry(session).or_insert_with(|| self.db.session("A"))
    }

    /// Refuses a step of `session` once a crash took its transaction.
    fn alive(&self, session: u64) -> Result<(), Refused> {
        if self.lost.contains(&session) { Err(Refused("its transaction was lost in a crash".into())) } else { Ok(()) }
    }

    /// The one row of `query` in `session`, each value as text.
    fn row(&mut self, session: u64, query: &str) -> Result<Vec<Option<String>>, Refused> {
        self.alive(session)?;
        let mut cursor = self.session(session).open_cursor(query).map_err(|e| refused(&e))?;
        let row = cursor.fetch().map_err(|e| refused(&e))?.unwrap_or_else(|| panic!("no row: {query}"));
        Ok(row.iter().map(|v| (!v.is_null()).then(|| v.to_string().trim().to_owned())).collect())
    }

    /// Runs `sql` in `session`.
    fn change(&mut self, session: u64, sql: &str) -> Result<(), Refused> {
        self.alive(session)?;
        self.session(session).run(sql).map(drop).map_err(|e| refused(&e))
    }

    /// Decides the oldest branch pending, as its coordinator decided it.
    fn decide_oldest(&mut self) {
        let Some((name, global, commits)) = self.pending.pop_front() else { return };
        if commits {
            self.db.commit_branch(&name, global).unwrap();
        } else {
            self.db.rollback_branch(&name).unwrap();
        }
    }

    /// A transaction ends. A few branches stay pending, so branches
    /// prepared meet the transactions after them.
    fn ended(&mut self) {
        self.ends += 1;
        self.since += 1;
        while self.pending.len() > usize::try_from(self.ends % 4).unwrap() {
            self.decide_oldest();
        }
        self.settle();
    }

    /// Notes the branches the last crash left that are decided by now, and
    /// once all are, how many transactions ended meanwhile.
    fn settle(&mut self) {
        if self.kept.is_empty() {
            return;
        }
        let held: Vec<Vec<u8>> = self.db.prepared_branches().into_iter().map(|b| b.name).collect();
        self.kept.retain(|name| held.contains(name));
        if self.kept.is_empty() {
            self.longest = self.longest.max(self.since);
        }
    }

    /// Crashes the database and opens it again from its files. Every
    /// branch pending is held prepared again, and every other session's
    /// transaction is lost.
    fn crash(&mut self, session: u64) {
        let db = opened(&self.dir);
        let kept: Vec<Vec<u8>> = db.prepared_branches().into_iter().map(|b| b.name).collect();
        let pending: Vec<Vec<u8>> = self.pending.iter().map(|(name, ..)| name.clone()).collect();
        let mut pending: Vec<Vec<u8>> = pending;
        pending.sort();
        assert_eq!(kept, pending, "every branch pending is kept again, and no other");
        assert!(self.kept.is_empty(), "the branches the last crash left were decided before this one");
        if !self.resumed {
            self.stalled += 1;
        }
        (self.kept, self.since, self.resumed) = (kept, 0, false);
        let old = std::mem::replace(&mut self.db, db);
        self.crashed.push((old, std::mem::take(&mut self.sessions)));
        self.lost = self.begun.iter().copied().filter(|&s| s != session).collect();
        self.crashes += 1;
    }
}

impl Store for Branched {
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused> {
        self.begun.insert(session);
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
        self.begun.remove(&session);
        self.ended();
        if self.lost.remove(&session) {
            return Outcome::Aborted;
        }
        self.commits += 1;
        self.time = self.time.max(self.db.greatest_global()) + 1;
        let name = format!("branch {}", self.commits).into_bytes();
        let time = self.time;
        if let Err(e) = self.session(session).prepare_branch(&name, time, &[]) {
            refused(&e);
            return Outcome::Aborted;
        }
        // Its coordinator rolls one in seven back, as if another branch
        // of its transaction refused, and commits the rest at its own
        // time. So each is decided after every branch prepared before it,
        // and none waits for another on this one thread.
        let commits = !self.commits.is_multiple_of(7);
        self.resumed |= commits && self.kept.is_empty();
        self.pending.push_back((name, time, commits));
        if self.since >= CRASH_EVERY {
            self.crash(session);
        }
        if commits { Outcome::Committed } else { Outcome::Aborted }
    }

    fn abort(&mut self, session: u64) {
        self.begun.remove(&session);
        self.ended();
        if !self.lost.remove(&session) {
            self.session(session).rollback().unwrap();
        }
    }
}

/// Runs `workload` at SERIALIZABLE from `seed` in `sessions` sessions,
/// every branch decided at the end, and checks its history.
fn branched_run(workload: &Workload, (sessions, txns): (u64, u64), seed: u64) {
    let scratch = Scratch::new(&format!("branched-{seed}"));
    let spec =
        Spec { workload: workload.clone(), sessions, txns, writers: Level::Serializable, readers: Level::Serializable, rollbacks: 50 };
    let mut store = Branched::new(&scratch, workload);
    let history = run(&mut store, &spec, seed);
    while !store.pending.is_empty() {
        store.decide_oldest();
    }
    assert!(store.db.prepared_branches().is_empty(), "every branch decided");
    assert!(store.crashes > 3, "{workload:?}, seed {seed}: {} crashes", store.crashes);
    // Progress: each crash's branches are decided by the coordinator's
    // own schedule, and a transaction commits after them before the next
    // crash, so the history commits at least once a crash.
    assert!(store.longest <= DECIDED_WITHIN, "{workload:?}, seed {seed}: decided after {} ends", store.longest);
    assert_eq!(store.stalled, 0, "{workload:?}, seed {seed}: crashes after which nothing committed");
    let checked = check(&history);
    assert!(checked.forbidden.is_empty(), "{workload:?}, seed {seed}:\n{}\nthe history: {:#?}", checked.report(), history.txns);
    assert!(u64::try_from(checked.committed).unwrap() >= store.crashes, "{workload:?}, seed {seed}: {} committed", checked.committed);
}

/// Verifies: [EXTENSION] RULES.md D3776, D3777 (the serializability of
/// branches prepared, under crashes). List-append, bank and register
/// histories at SERIALIZABLE, each transaction committed as a branch
/// over ranges, some decided only after other transactions ran beside
/// them prepared, some rolled back by their coordinator, the database
/// crashed every few commits and its branches kept again, hold no G0, G1
/// or G2 and no wrong bank total. A branch kept again counts as having
/// read its tables whole, so until it is decided it refuses every writer
/// of them. Its coordinator decides it within four transactions ended
/// after the crash (`DECIDED_WITHIN`), and a transaction commits after that before
/// the next crash, so the refusals end and the history goes on.
#[test]
fn branches_prepared_stay_serializable_through_crashes() {
    for workload in [Workload::ListAppend { keys: 4 }, Workload::Register { keys: 4 }, Workload::Bank { accounts: 4, each: 100 }] {
        for seed in 0..2 {
            branched_run(&workload, (4, 300), seed);
        }
    }
}
