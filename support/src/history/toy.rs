//! \[TOOL\] A toy store of versioned keys, correct at each level unless a
//! flaw is planted in it (RULES.md D1888). It is the store the checker's
//! own tests run against, so every anomaly class is known to be found
//! where planted and never where not.
//!
//! Each key holds a chain of versions, in the order they were installed.
//! Without a flaw a transaction at READ UNCOMMITTED or READ COMMITTED
//! reads the newest committed version at each read, and one at REPEATABLE
//! READ or SERIALIZABLE reads its snapshot, taken as it began. Writes wait
//! in the transaction and are installed at its commit, in commit order. A
//! write to a key another open transaction has written is refused at
//! once, as a lock that does not wait would refuse it, so no transaction
//! reads its own write of a key before another's commit there. A
//! snapshot's commit is refused if a key it wrote was committed by
//! another since its snapshot, the first committer winning, and at
//! SERIALIZABLE also if a key it read was, so every commit read what was
//! newest when it committed and the commits are serializable in their
//! order.

use std::collections::{BTreeMap, BTreeSet};

use super::driver::{Refused, Store};
use super::{Key, Level, Outcome, Value};

/// A flaw planted in the toy store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flaw {
    /// None. Each level is kept.
    None,
    /// Writes are installed as they are made, in the order made, and every
    /// read sees them, committed or not. It plants G0, G1a, G1b and G1c.
    Dirty,
    /// A snapshot is ignored by reads, which read the newest committed
    /// version. It plants G-single at REPEATABLE READ.
    FreshReads,
    /// SERIALIZABLE does not check reads at commit. It plants G2.
    NoValidation,
}

/// A version's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    Committed(u64),
    Aborted,
}

/// A version of a key.
#[derive(Debug, Clone)]
struct Version {
    value: Value,
    amount: i64,
    txn: u64,
    state: State,
}

/// A transaction open in a session.
#[derive(Debug, Clone)]
struct Open {
    txn: u64,
    level: Level,
    snapshot: u64,
    /// Writes waiting for the commit, in order.
    writes: Vec<(Key, Value, i64)>,
    read: BTreeSet<Key>,
}

/// The toy store.
#[derive(Debug)]
pub struct Toy {
    flaw: Flaw,
    chains: BTreeMap<Key, Vec<Version>>,
    initial: BTreeMap<Key, i64>,
    open: BTreeMap<u64, Open>,
    clock: u64,
    txns: u64,
}

impl Toy {
    /// A store of `flaw` whose keys hold the amounts `initial` before any
    /// write.
    pub fn new(flaw: Flaw, initial: BTreeMap<Key, i64>) -> Toy {
        Toy { flaw, chains: BTreeMap::new(), initial, open: BTreeMap::new(), clock: 0, txns: 0 }
    }

    /// The transaction open in `session`.
    fn open(&self, session: u64) -> Result<&Open, Refused> {
        self.open.get(&session).ok_or_else(|| Refused(format!("session {session} has no transaction")))
    }

    /// Whether `open` reads its snapshot.
    fn snapshots(&self, open: &Open) -> bool {
        open.level >= Level::RepeatableRead && self.flaw != Flaw::FreshReads
    }

    /// Whether `open` sees `version`.
    fn visible(&self, open: &Open, version: &Version) -> bool {
        match version.state {
            State::Committed(at) => version.txn == open.txn || !self.snapshots(open) || at <= open.snapshot,
            State::Pending => version.txn == open.txn || self.flaw == Flaw::Dirty,
            State::Aborted => false,
        }
    }

    /// The versions of `key` `open` sees, in order.
    fn seen(&self, open: &Open, key: Key) -> Vec<(Value, i64)> {
        let chain = self.chains.get(&key).map_or(&[][..], Vec::as_slice);
        let mut seen: Vec<(Value, i64)> = chain.iter().filter(|v| self.visible(open, v)).map(|v| (v.value, v.amount)).collect();
        seen.extend(open.writes.iter().filter(|w| w.0 == key).map(|w| (w.1, w.2)));
        seen
    }

    /// Whether another transaction committed `key` after `snapshot`.
    fn changed_since(&self, key: Key, txn: u64, snapshot: u64) -> bool {
        self.chains.get(&key).into_iter().flatten().any(|v| v.txn != txn && matches!(v.state, State::Committed(at) if at > snapshot))
    }

    /// Whether `open`'s commit is refused. A dirty store checks nothing.
    fn refused(&self, open: &Open) -> bool {
        if open.level < Level::RepeatableRead || self.flaw == Flaw::Dirty {
            return false;
        }
        let wrote = open.writes.iter().any(|w| self.changed_since(w.0, open.txn, open.snapshot));
        let validates = open.level == Level::Serializable && self.flaw != Flaw::NoValidation;
        wrote || (validates && open.read.iter().any(|k| self.changed_since(*k, open.txn, open.snapshot)))
    }

    /// Makes a write of `session`'s transaction, installed now if dirty.
    fn put(&mut self, session: u64, key: Key, (value, amount): (Value, i64)) -> Result<(), Refused> {
        let txn = self.open(session)?.txn;
        let held = self.open.values().any(|o| o.txn != txn && o.writes.iter().any(|w| w.0 == key));
        if held && self.flaw != Flaw::Dirty {
            return Err(Refused(format!("key {key} is written by another open transaction")));
        }
        if self.flaw == Flaw::Dirty {
            self.chains.entry(key).or_default().push(Version { value, amount, txn, state: State::Pending });
        } else if let Some(open) = self.open.get_mut(&session) {
            open.writes.push((key, value, amount));
        }
        Ok(())
    }

    /// Notes that `session`'s transaction read `key`.
    fn noted(&mut self, session: u64, key: Key) {
        if let Some(open) = self.open.get_mut(&session) {
            open.read.insert(key);
        }
    }

    /// Sets the state of every version of `txn` pending.
    fn settle(&mut self, txn: u64, state: State) {
        for version in self.chains.values_mut().flatten().filter(|v| v.txn == txn && v.state == State::Pending) {
            version.state = state;
        }
    }
}

impl Store for Toy {
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused> {
        self.txns += 1;
        let open = Open { txn: self.txns, level, snapshot: self.clock, writes: Vec::new(), read: BTreeSet::new() };
        self.open.insert(session, open);
        Ok(())
    }

    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused> {
        let newest = self.seen(self.open(session)?, key).last().copied();
        self.noted(session, key);
        let initial = self.initial.get(&key).copied().unwrap_or(0);
        Ok(newest.map_or((None, initial), |(v, a)| (Some(v), a)))
    }

    fn write(&mut self, session: u64, key: Key, written: (Value, i64)) -> Result<(), Refused> {
        self.put(session, key, written)
    }

    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused> {
        let seen = self.seen(self.open(session)?, key).into_iter().map(|(v, _)| v).collect();
        self.noted(session, key);
        Ok(seen)
    }

    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused> {
        self.put(session, key, (element, 0))
    }

    fn commit(&mut self, session: u64) -> Outcome {
        let Some(open) = self.open.remove(&session) else { return Outcome::Aborted };
        if self.refused(&open) {
            self.settle(open.txn, State::Aborted);
            return Outcome::Aborted;
        }
        self.clock += 1;
        let at = self.clock;
        self.settle(open.txn, State::Committed(at));
        for (key, value, amount) in open.writes {
            self.chains.entry(key).or_default().push(Version { value, amount, txn: open.txn, state: State::Committed(at) });
        }
        Outcome::Committed
    }

    fn abort(&mut self, session: u64) {
        if let Some(open) = self.open.remove(&session) {
            self.settle(open.txn, State::Aborted);
        }
    }

    fn orders(&self) -> BTreeMap<Key, Vec<Value>> {
        let committed = |v: &&Version| matches!(v.state, State::Committed(_));
        self.chains.iter().map(|(k, chain)| (*k, chain.iter().filter(committed).map(|v| v.value).collect())).collect()
    }
}
