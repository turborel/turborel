//! \[TOOL\] The driver that runs a workload over a store and records its
//! history (RULES.md D1888). The [`Store`] seam is what a store under test
//! offers, the toy store (`toy.rs`) or a real database. Sessions run at
//! once, each one transaction at a time, and at each step the seed picks
//! the session that takes its next step, so transactions interleave
//! statement by statement on one thread. A run is the same each time its
//! seed is given, and no step can wait on another session. Then the final
//! reads of every key run alone.
//!
//! A script plays a schedule written out, step by step, for an anomaly
//! planted on purpose.

use std::collections::BTreeMap;

use super::workloads::{Plan, Spec, Step};
use super::{History, Key, Level, Op, Outcome, Recorder, Value};
use crate::rng::Rng;

/// Why a store refused an operation. The transaction is rolled back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

/// \[TOOL\] What a store under test offers. Each call is of the transaction
/// open in a session. A refused one had no effect, and the driver then
/// rolls the transaction back.
pub trait Store {
    /// Begins a transaction at `level` in `session`.
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused>;
    /// Reads register `key`, its value, none if never written, and its
    /// amount.
    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused>;
    /// Writes `value` holding `amount` to register `key`.
    fn write(&mut self, session: u64, key: Key, written: (Value, i64)) -> Result<(), Refused>;
    /// Reads list `key`.
    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused>;
    /// Appends `element` to list `key`.
    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused>;
    /// Commits, as the store answers.
    fn commit(&mut self, session: u64) -> Outcome;
    /// Rolls back.
    fn abort(&mut self, session: u64);
    /// The order of each register's versions, where the store knows it.
    fn orders(&self) -> BTreeMap<Key, Vec<Value>> {
        BTreeMap::new()
    }
}

/// A transaction under way.
#[derive(Debug, Clone)]
struct Active {
    plan: Plan,
    at: usize,
    /// The amounts it read, by key.
    read: BTreeMap<Key, i64>,
}

/// The driver's state across sessions.
struct Driver<'s> {
    store: &'s mut dyn Store,
    recorder: Recorder,
    /// The last value given to a write or an append.
    values: Value,
}

/// Runs `spec` over `store` from `seed`, and gives its history.
pub fn run(store: &mut dyn Store, spec: &Spec, seed: u64) -> History {
    let mut rng = Rng::new(seed);
    let mut d = Driver { store, recorder: Recorder::new(spec.workload.bank()), values: 0 };
    let sessions = usize::try_from(spec.sessions.max(1)).unwrap();
    let mut active: Vec<Option<Active>> = vec![None; sessions];
    let mut begun = 0;
    while begun < spec.txns || active.iter().any(Option::is_some) {
        let s = rng.index(sessions);
        let session = u64::try_from(s).unwrap();
        let current = active[s].take();
        active[s] = if let Some(a) = current {
            d.step(session, a)
        } else if begun < spec.txns {
            begun += 1;
            d.begin(session, spec.plan(&mut rng))
        } else {
            None
        };
    }
    let mut last = d.begin(0, spec.finals());
    while let Some(a) = last {
        last = d.step(0, a);
    }
    let orders = if spec.workload.lists() { BTreeMap::new() } else { d.store.orders() };
    d.recorder.finish(orders)
}

impl Driver<'_> {
    /// Begins `plan` in `session`, if the store lets it.
    fn begin(&mut self, session: u64, plan: Plan) -> Option<Active> {
        self.recorder.begin(session, plan.level);
        if self.store.begin(session, plan.level).is_err() {
            self.recorder.end(session, Outcome::Aborted);
            return None;
        }
        Some(Active { plan, at: 0, read: BTreeMap::new() })
    }

    /// A new value.
    fn value(&mut self) -> Value {
        self.values += 1;
        self.values
    }

    /// Takes the next step of `a` in `session`, or ends it. It gives the
    /// transaction if it goes on.
    fn step(&mut self, session: u64, mut a: Active) -> Option<Active> {
        let Some(step) = a.plan.steps.get(a.at).copied() else {
            let outcome = if a.plan.rolls_back {
                self.store.abort(session);
                Outcome::Aborted
            } else {
                self.store.commit(session)
            };
            self.recorder.end(session, outcome);
            return None;
        };
        a.at += 1;
        match self.take(session, step, &mut a.read) {
            Ok(op) => {
                self.recorder.op(session, op);
                Some(a)
            }
            Err(_) => {
                self.store.abort(session);
                self.recorder.end(session, Outcome::Aborted);
                None
            }
        }
    }

    /// Carries out `step`, giving the operation as recorded.
    fn take(&mut self, session: u64, step: Step, read: &mut BTreeMap<Key, i64>) -> Result<Op, Refused> {
        match step {
            Step::Read(key) => {
                let (saw, amount) = self.store.read(session, key)?;
                read.insert(key, amount);
                Ok(Op::Read { key, saw, amount })
            }
            Step::Write(key) => {
                let value = self.value();
                self.store.write(session, key, (value, 0))?;
                Ok(Op::Write { key, value, amount: 0 })
            }
            Step::Add(key, by) => {
                let (value, amount) = (self.value(), read.get(&key).copied().unwrap_or(0) + by);
                self.store.write(session, key, (value, amount))?;
                read.insert(key, amount);
                Ok(Op::Write { key, value, amount })
            }
            Step::ReadList(key) => Ok(Op::ReadList { key, saw: self.store.read_list(session, key)? }),
            Step::Append(key) => {
                let element = self.value();
                self.store.append(session, key, element)?;
                Ok(Op::Append { key, element })
            }
        }
    }
}

/// One step of a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Begin a transaction at the level.
    Begin(Level),
    /// Read a register.
    Read(Key),
    /// Write a value holding an amount to a register.
    Write(Key, Value, i64),
    /// Read a list.
    ReadList(Key),
    /// Append an element to a list.
    Append(Key, Value),
    /// Commit.
    Commit,
    /// Roll back.
    Abort,
}

/// Plays `script` over `store`, each step in the session it names, and
/// gives the history. A step refused rolls its transaction back. The
/// store's orders are taken unless `lists`.
pub fn play(store: &mut dyn Store, script: &[(u64, Action)], bank: Option<(Vec<Key>, i64)>, lists: bool) -> History {
    let mut recorder = Recorder::new(bank);
    for &(session, action) in script {
        let done = match action {
            Action::Begin(level) => {
                recorder.begin(session, level);
                store.begin(session, level).map(|()| None)
            }
            Action::Read(key) => store.read(session, key).map(|(saw, amount)| Some(Op::Read { key, saw, amount })),
            Action::Write(key, value, amount) => {
                store.write(session, key, (value, amount)).map(|()| Some(Op::Write { key, value, amount }))
            }
            Action::ReadList(key) => store.read_list(session, key).map(|saw| Some(Op::ReadList { key, saw })),
            Action::Append(key, element) => store.append(session, key, element).map(|()| Some(Op::Append { key, element })),
            Action::Commit => {
                let outcome = store.commit(session);
                recorder.end(session, outcome);
                Ok(None)
            }
            Action::Abort => {
                store.abort(session);
                recorder.end(session, Outcome::Aborted);
                Ok(None)
            }
        };
        match done {
            Ok(Some(op)) => recorder.op(session, op),
            Ok(None) => {}
            Err(_) => {
                store.abort(session);
                recorder.end(session, Outcome::Aborted);
            }
        }
    }
    recorder.finish(if lists { BTreeMap::new() } else { store.orders() })
}
