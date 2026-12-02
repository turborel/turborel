//! \[TOOL\] The history recorder (RULES.md D1888). A client tells it each
//! transaction it begins, each operation that took effect with what a
//! read returned, and how the transaction ended. An operation the store
//! refused is not told, as it had no effect.

use std::collections::BTreeMap;

use super::{History, Key, Level, Op, Outcome, Txn, Value};

/// A history being recorded, its transactions open by session.
#[derive(Debug, Default)]
pub struct Recorder {
    history: History,
    open: BTreeMap<u64, Txn>,
    next: u64,
}

impl Recorder {
    /// A recorder of a bank of `accounts` holding `total`, or of no bank.
    pub fn new(bank: Option<(Vec<Key>, i64)>) -> Recorder {
        Recorder { history: History { bank, ..History::default() }, open: BTreeMap::new(), next: 1 }
    }

    /// Session `session` began a transaction at `level`. It gives the
    /// transaction's number.
    pub fn begin(&mut self, session: u64, level: Level) -> u64 {
        let id = self.next;
        self.next += 1;
        self.open.insert(session, Txn { id, session, level, outcome: Outcome::Unknown, ops: Vec::new() });
        id
    }

    /// The transaction open in `session` did `op`.
    pub fn op(&mut self, session: u64, op: Op) {
        if let Some(txn) = self.open.get_mut(&session) {
            txn.ops.push(op);
        }
    }

    /// The transaction open in `session` ended as `outcome`.
    pub fn end(&mut self, session: u64, outcome: Outcome) {
        if let Some(mut txn) = self.open.remove(&session) {
            txn.outcome = outcome;
            self.history.txns.push(txn);
        }
    }

    /// The history, with the order of each key's versions the store told,
    /// if any. A transaction still open is of unknown outcome.
    pub fn finish(mut self, orders: BTreeMap<Key, Vec<Value>>) -> History {
        let open: Vec<Txn> = std::mem::take(&mut self.open).into_values().collect();
        self.history.txns.extend(open);
        self.history.txns.sort_by_key(|t| t.id);
        self.history.orders = orders;
        self.history
    }
}
