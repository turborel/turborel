//! \[TOOL\] The workloads histories are made of (RULES.md D1888), each a
//! generator of transactions from a seed.
//!
//! List-append reads and appends to a few lists. Every list read shows the
//! order of the elements before it, so each key's version order is known.
//! A bank moves amounts between accounts, each transfer reading both and
//! writing both, and audits read every account. Its total never changes.
//! Registers are read and written, a write most often after a read of its
//! key, so the order of the versions is known in part.

use std::collections::BTreeMap;

use super::{Key, Level};
use crate::rng::Rng;

/// Per mille of list-append operations that read, the rest appending,
/// so a list is read about as often as it grows.
const LIST_READS: u32 = 500;
/// Per mille of register operations that read alone.
const REGISTER_READS: u32 = 400;
/// Per mille of register writes that read their key first.
const READ_FIRST: u32 = 700;
/// Per mille of a bank's transactions that audit it.
const AUDITS: u32 = 200;
/// The most operations of a list-append or register transaction.
const MOST_OPS: u64 = 4;
/// The most a transfer moves.
const MOST_MOVED: u64 = 5;

/// What a workload is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Workload {
    /// Lists of the keys `0..keys`.
    ListAppend {
        /// How many lists.
        keys: u64,
    },
    /// Registers of the keys `0..keys`.
    Register {
        /// How many registers.
        keys: u64,
    },
    /// A bank of the accounts `0..accounts`, each holding `each` at first.
    Bank {
        /// How many accounts.
        accounts: u64,
        /// What each holds at first.
        each: i64,
    },
}

impl Workload {
    /// Its keys.
    pub fn keys(&self) -> Vec<Key> {
        match self {
            Workload::ListAppend { keys } | Workload::Register { keys } => (0..*keys).collect(),
            Workload::Bank { accounts, .. } => (0..*accounts).collect(),
        }
    }

    /// What each key holds before any write, its amount.
    pub fn initial(&self) -> BTreeMap<Key, i64> {
        let each = match self {
            Workload::ListAppend { .. } | Workload::Register { .. } => 0,
            Workload::Bank { each, .. } => *each,
        };
        self.keys().into_iter().map(|k| (k, each)).collect()
    }

    /// Of a bank, its accounts and its total.
    pub fn bank(&self) -> Option<(Vec<Key>, i64)> {
        match self {
            Workload::Bank { accounts, each } => {
                let count = i64::try_from(*accounts).unwrap();
                Some((self.keys(), each * count))
            }
            Workload::ListAppend { .. } | Workload::Register { .. } => None,
        }
    }

    /// Whether its keys are lists.
    pub fn lists(&self) -> bool {
        matches!(self, Workload::ListAppend { .. })
    }
}

/// One step of a transaction's plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Read a register.
    Read(Key),
    /// Write a new value to a register.
    Write(Key),
    /// Read a list.
    ReadList(Key),
    /// Append a new element to a list.
    Append(Key),
    /// Write a register holding what the transaction read of it, changed
    /// by the amount.
    Add(Key, i64),
}

/// A transaction to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Its level.
    pub level: Level,
    /// Its steps.
    pub steps: Vec<Step>,
    /// Whether it rolls back at its end rather than commit.
    pub rolls_back: bool,
}

/// What a run of a workload is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// The workload.
    pub workload: Workload,
    /// Sessions, each running one transaction at a time.
    pub sessions: u64,
    /// Transactions, besides the final reads.
    pub txns: u64,
    /// The level of a transaction that writes.
    pub writers: Level,
    /// The level of a transaction that only reads.
    pub readers: Level,
    /// Per mille of transactions that roll back at their end.
    pub rollbacks: u32,
}

impl Spec {
    /// The next transaction's plan.
    pub fn plan(&self, rng: &mut Rng) -> Plan {
        let steps = match &self.workload {
            Workload::ListAppend { keys } => {
                mixed(rng, *keys, |rng, k| if rng.chance(LIST_READS) { vec![Step::ReadList(k)] } else { vec![Step::Append(k)] })
            }
            Workload::Register { keys } => mixed(rng, *keys, register),
            Workload::Bank { accounts, .. } => bank(rng, *accounts),
        };
        let writes = steps.iter().any(|s| matches!(s, Step::Write(_) | Step::Append(_) | Step::Add(..)));
        let level = if writes { self.writers } else { self.readers };
        Plan { level, steps, rolls_back: rng.chance(self.rollbacks) }
    }

    /// The final reads, of every key, so every list's order is known.
    pub fn finals(&self) -> Plan {
        let steps =
            self.workload.keys().into_iter().map(|k| if self.workload.lists() { Step::ReadList(k) } else { Step::Read(k) }).collect();
        Plan { level: self.readers, steps, rolls_back: false }
    }
}

/// One to `MOST_OPS` operations of `each` on keys at random.
fn mixed(rng: &mut Rng, keys: u64, each: fn(&mut Rng, Key) -> Vec<Step>) -> Vec<Step> {
    let count = rng.between(1, MOST_OPS);
    (0..count)
        .flat_map(|_| {
            let key = rng.below(keys);
            each(rng, key)
        })
        .collect()
}

/// A register's read, or its write, most often after a read of it.
fn register(rng: &mut Rng, key: Key) -> Vec<Step> {
    if rng.chance(REGISTER_READS) {
        return vec![Step::Read(key)];
    }
    if rng.chance(READ_FIRST) { vec![Step::Read(key), Step::Write(key)] } else { vec![Step::Write(key)] }
}

/// A bank's audit, or a transfer between two accounts.
fn bank(rng: &mut Rng, accounts: u64) -> Vec<Step> {
    if accounts < 2 || rng.chance(AUDITS) {
        return (0..accounts).map(Step::Read).collect();
    }
    let from = rng.below(accounts);
    let to = (from + rng.between(1, accounts - 1)) % accounts;
    let moved = i64::try_from(rng.between(1, MOST_MOVED)).unwrap();
    vec![Step::Read(from), Step::Read(to), Step::Add(from, -moved), Step::Add(to, moved)]
}
