//! \[TOOL\] Histories of transactions, and a checker of our own of the
//! phenomena each isolation level excludes [ISO/IEC 9075-2:2023 §4.43.4,
//! Table 11] (RULES.md D1885 to D1889).
//!
//! A history is what clients saw. Each transaction is the reads and writes
//! it made, with what each read returned, and how it ended. Every value
//! written to a key is written once, so a read names the write it saw.
//! The checker builds the direct serialization graph of Atul Adya, "Weak
//! Consistency, A Generalized Theory and Optimistic Implementations for
//! Distributed Transactions" (PhD thesis, MIT, 1999), §3.1. Its edges are
//! write-write, write-read and read-write dependencies, and it looks for
//! the phenomena of §3.2 G0, G1a, G1b, G1c, G-single and G2
//! (`anomaly.rs`). It reports only those the level of the transactions
//! involved excludes (`levels.rs`).
//!
//! Three workloads make the histories (`workloads.rs`). List-append's
//! appends make every key's version order known from its reads. A bank's
//! transfers keep its total, which every audit must read. Registers are
//! read and written, their version orders known where the store tells
//! them or a transaction read a key before writing it (`orders.rs`). The
//! same driver runs them over a toy store (`toy.rs`), whose flaws plant
//! each anomaly, and over a real database through the `Store` seam.
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    clippy::missing_errors_doc,
    reason = "test code: a panic is a test failure (RULES.md R-TEST-4)"
)]

mod anomaly;
mod cycles;
mod driver;
mod graph;
mod levels;
mod orders;
mod recorder;
pub mod toy;
pub mod workloads;

use std::collections::BTreeMap;

pub use anomaly::{Anomaly, Class, Edge, Kind};
pub use driver::{Action, Refused, Store, play, run};
pub use recorder::Recorder;

/// A key of the store.
pub type Key = u64;

/// A value written to a key, or an element appended to it. Each is
/// written once in a history, so a read names the write it saw.
pub type Value = u64;

/// One operation of a transaction, as its client saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// A register read. It saw the value `saw`, or the key's first
    /// version if none, holding `amount`.
    Read {
        /// The key read.
        key: Key,
        /// The value read, none for the version before any write.
        saw: Option<Value>,
        /// The amount the version holds, of a bank's account.
        amount: i64,
    },
    /// A register write of `value`, holding `amount`.
    Write {
        /// The key written.
        key: Key,
        /// The value, never written before.
        value: Value,
        /// The amount, of a bank's account.
        amount: i64,
    },
    /// A list read. It saw the elements `saw`, in order.
    ReadList {
        /// The key read.
        key: Key,
        /// The list read.
        saw: Vec<Value>,
    },
    /// An append of `element` to a key's list.
    Append {
        /// The key appended to.
        key: Key,
        /// The element, never appended before.
        element: Value,
    },
}

/// How a transaction ended, as its client knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Its commit succeeded.
    Committed,
    /// It was rolled back, or its commit was refused.
    Aborted,
    /// Its commit was asked and no answer came. It committed if any
    /// committed transaction saw what it wrote.
    Unknown,
}

/// An isolation level [ISO/IEC 9075-2:2023 §4.43.4], weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// READ UNCOMMITTED.
    ReadUncommitted,
    /// READ COMMITTED.
    ReadCommitted,
    /// REPEATABLE READ.
    RepeatableRead,
    /// SERIALIZABLE.
    Serializable,
}

impl Level {
    /// Every level, weakest first.
    pub const ALL: [Level; 4] = [Level::ReadUncommitted, Level::ReadCommitted, Level::RepeatableRead, Level::Serializable];

    /// The level's name in SQL.
    pub fn sql(self) -> &'static str {
        match self {
            Level::ReadUncommitted => "READ UNCOMMITTED",
            Level::ReadCommitted => "READ COMMITTED",
            Level::RepeatableRead => "REPEATABLE READ",
            Level::Serializable => "SERIALIZABLE",
        }
    }
}

/// One transaction of a history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Txn {
    /// Its number, unique in the history.
    pub id: u64,
    /// The session that ran it.
    pub session: u64,
    /// Its isolation level.
    pub level: Level,
    /// How it ended.
    pub outcome: Outcome,
    /// What it did, in order.
    pub ops: Vec<Op>,
}

/// A history, the transactions in the order they began, and what the store
/// told of the order of each key's versions, if it told any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    /// The transactions.
    pub txns: Vec<Txn>,
    /// Of a register key, values in the order the store installed them.
    pub orders: BTreeMap<Key, Vec<Value>>,
    /// Of a bank, its accounts and the total they always hold.
    pub bank: Option<(Vec<Key>, i64)>,
}

/// What a check found.
#[derive(Debug, Clone, Default)]
pub struct Checked {
    /// Each class found, with one instance, its cycle as short as found.
    /// Of every level, whether it excludes the class or not.
    pub found: Vec<Anomaly>,
    /// Those of `found` the levels of their transactions exclude.
    pub forbidden: Vec<Anomaly>,
    /// Transactions in the graph, committed or seen to have.
    pub committed: usize,
    /// The graph's edges.
    pub edges: usize,
}

impl Checked {
    /// Whether the class `class` was found, excluded or not.
    pub fn found(&self, class: Class) -> bool {
        self.found.iter().any(|a| a.class == class)
    }

    /// The forbidden anomalies, one paragraph each, or nothing.
    pub fn report(&self) -> String {
        self.forbidden.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
    }
}

/// Checks `history`. Each class of anomaly is kept once, the first found
/// of a class not a cycle, and of a cycle the shortest found.
pub fn check(history: &History) -> Checked {
    let built = graph::build(history);
    let mut first: Vec<Anomaly> = Vec::new();
    for anomaly in &built.anomalies {
        if !first.iter().any(|a| a.class == anomaly.class) {
            first.push(anomaly.clone());
        }
    }
    let mut forbidden: Vec<Anomaly> = Vec::new();
    for anomaly in built.anomalies.iter().filter(|a| levels::excludes(a.level, a.class)) {
        if !forbidden.iter().any(|a| a.class == anomaly.class) {
            forbidden.push(anomaly.clone());
        }
    }
    first.extend(cycles::search(&built, false));
    forbidden.extend(cycles::search(&built, true));
    Checked { found: first, forbidden, committed: built.committed.iter().filter(|c| **c).count(), edges: built.edges.len() }
}
