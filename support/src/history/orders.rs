//! \[TOOL\] Each key's version order, as far as a history shows it, and
//! the checks of its reads (RULES.md D1887).
//!
//! A list's versions are its prefixes, so the longest list a committed
//! transaction read, its elements of aborted writers left out, orders
//! every element in it, and every other read must be a prefix of it. A
//! register's order is known where the store told it (`History::orders`),
//! and in part where a transaction read a key and then wrote it, as its
//! version follows the one it read. No update is lost at any level
//! [ISO/IEC 9075-2:2023 §4.43.4], so no other version falls between them
//! unless the history shows a cycle.

use std::collections::{BTreeMap, BTreeSet};

use super::anomaly::Class;
use super::graph::{Built, Written, seen};
use super::{Key, Level, Op, Outcome, Value};

/// The known order of each key's versions, as the versions known to come
/// after each version, none for a key's first.
#[derive(Debug, Default)]
pub(super) struct Orders {
    next: BTreeMap<(Key, Option<Value>), BTreeSet<Value>>,
}

impl Orders {
    /// That `after` follows `before` of `key`.
    fn follows(&mut self, key: Key, before: Option<Value>, after: Value) {
        if before != Some(after) {
            self.next.entry((key, before)).or_default().insert(after);
        }
    }

    /// Every pair known, as key, the earlier and the later.
    pub(super) fn pairs(&self) -> impl Iterator<Item = (Key, Option<Value>, Value)> + '_ {
        self.next.iter().flat_map(|((key, before), afters)| afters.iter().map(move |after| (*key, *before, *after)))
    }

    /// The versions of `key` known to follow `before`.
    pub(super) fn after(&self, key: Key, before: Option<Value>) -> impl Iterator<Item = &Value> {
        self.next.get(&(key, before)).into_iter().flatten()
    }
}

/// The version `op` read, if it is a read. A list's is its last element.
pub(super) fn version_read(op: &Op) -> Option<(Key, Option<Value>)> {
    match op {
        Op::Read { key, saw, .. } => Some((*key, *saw)),
        Op::ReadList { key, saw } => Some((*key, saw.last().copied())),
        Op::Write { .. } | Op::Append { .. } => None,
    }
}

/// The orders of `built`'s history. Two list reads that cannot both be
/// prefixes of one order are an anomaly.
pub(super) fn build(built: &mut Built<'_>, writes: &BTreeMap<(Key, Value), Written>) -> Orders {
    let mut orders = Orders::default();
    lists(built, writes, &mut orders);
    let history = built.history;
    for (key, values) in &history.orders {
        let mut before = None;
        for value in values.iter().filter(|v| writes.get(&(*key, **v)).is_some_and(|w| built.committed[w.txn])) {
            orders.follows(*key, before, *value);
            before = Some(*value);
        }
    }
    for (place, txn) in history.txns.iter().enumerate().filter(|(p, _)| built.committed[*p]) {
        let mut read: BTreeMap<Key, Option<Value>> = BTreeMap::new();
        let mut wrote: BTreeMap<Key, Value> = BTreeMap::new();
        for op in &txn.ops {
            match op {
                Op::Read { key, saw, .. } => {
                    if !wrote.contains_key(key) {
                        read.entry(*key).or_insert(*saw);
                    }
                }
                Op::Write { key, value, .. } => {
                    wrote.insert(*key, *value);
                }
                Op::ReadList { .. } | Op::Append { .. } => {}
            }
        }
        for (key, value) in wrote {
            if let Some(before) = read.get(&key).filter(|_| writes.get(&(key, value)).is_some_and(|w| w.txn == place)) {
                orders.follows(key, *before, value);
            }
        }
    }
    orders
}

/// The orders of the lists. A list's elements whose writers are not in the
/// graph are left out of it.
fn lists(built: &mut Built<'_>, writes: &BTreeMap<(Key, Value), Written>, orders: &mut Orders) {
    let mut longest: BTreeMap<Key, (usize, Vec<Value>)> = BTreeMap::new();
    let mut reads = Vec::new();
    for (place, txn) in built.history.txns.iter().enumerate().filter(|(p, _)| built.committed[*p]) {
        for op in &txn.ops {
            let Op::ReadList { key, saw } = op else { continue };
            let kept: Vec<Value> =
                saw.iter().copied().filter(|v| writes.get(&(*key, *v)).is_some_and(|w| built.committed[w.txn])).collect();
            let entry = longest.entry(*key).or_default();
            if kept.len() > entry.1.len() {
                *entry = (place, kept.clone());
            }
            reads.push((place, *key, kept));
        }
    }
    let mut refused = BTreeSet::new();
    for (place, key, kept) in reads {
        let (other, order) = &longest[&key];
        if !order.starts_with(&kept) && !refused.contains(&key) {
            refused.insert(key);
            let note = format!("key {key} read as {kept:?} and as {order:?}, neither a prefix of the other");
            let found = built.anomaly(Class::Incompatible, (Level::ReadUncommitted, &[place, *other]), Vec::new(), note);
            built.anomalies.push(found);
        }
    }
    for (key, (_, order)) in longest {
        let mut before = None;
        for value in order {
            orders.follows(key, before, value);
            before = Some(value);
        }
    }
}

/// Checks every read of a transaction in the graph. It saw a value some
/// transaction wrote there, with the amount written, not one an aborted
/// transaction wrote (G1a), and not one its writer wrote over before it
/// ended (G1b). A list holds no element twice. A bank's audit reads its
/// total.
pub(super) fn check_reads(built: &mut Built<'_>, writes: &BTreeMap<(Key, Value), Written>) {
    let (history, committed) = (built.history, built.committed.clone());
    for (place, txn) in history.txns.iter().enumerate().filter(|(p, _)| committed[*p]) {
        for op in &txn.ops {
            if let Op::ReadList { key, saw } = op {
                duplicates(built, place, *key, saw);
            }
            if let Op::Read { key, saw: Some(value), amount } = op {
                amounts(built, place, writes.get(&(*key, *value)).map(|w| w.amount), (*key, *value, *amount));
            }
            let last = version_read(op).and_then(|(key, v)| v.map(|v| (key, v)));
            for (key, value) in seen(op) {
                let Some(w) = writes.get(&(key, value)) else {
                    let note = format!("key {key} read as {value}, which no transaction wrote there");
                    let found = built.anomaly(Class::Garbage, (Level::ReadUncommitted, &[place]), Vec::new(), note);
                    built.anomalies.push(found);
                    continue;
                };
                let edge = vec![built.edge(&read_arc(w.txn, place, key, value))];
                if w.txn != place && history.txns[w.txn].outcome == Outcome::Aborted {
                    let note = format!("key {key} read as {value}, which an aborted transaction wrote");
                    built.anomalies.push(built.anomaly(Class::G1a, (txn.level, &[w.txn, place]), edge, note));
                } else if w.txn != place && !w.last && last == Some((key, value)) {
                    let note = format!("key {key} read as {value}, which its writer wrote over before it ended");
                    built.anomalies.push(built.anomaly(Class::G1b, (txn.level, &[w.txn, place]), edge, note));
                }
            }
        }
        audit(built, place);
    }
}

/// The write-read edge of a read of `value` of `key`, for a report.
fn read_arc(from: usize, to: usize, key: Key, value: Value) -> super::graph::Arc {
    let kind = super::Kind::WriteRead;
    super::graph::Arc { from, to, kind, key, before: Some(value), after: Some(value), level: Level::ReadUncommitted }
}

/// A list read holding an element twice.
fn duplicates(built: &mut Built<'_>, place: usize, key: Key, saw: &[Value]) {
    let mut held = BTreeSet::new();
    let mut twice = None;
    for v in saw {
        if held.contains(v) {
            twice = Some(*v);
            break;
        }
        held.insert(*v);
    }
    if let Some(twice) = twice {
        let note = format!("key {key} read as {saw:?}, holding {twice} twice");
        let found = built.anomaly(Class::Duplicate, (Level::ReadUncommitted, &[place]), Vec::new(), note);
        built.anomalies.push(found);
    }
}

/// A register read whose amount is not the one its value was written with.
fn amounts(built: &mut Built<'_>, place: usize, written: Option<i64>, (key, value, amount): (Key, Value, i64)) {
    if let Some(written) = written.filter(|w| *w != amount) {
        let note = format!("key {key} read as {value} holding {amount}, which was written holding {written}");
        let found = built.anomaly(Class::Garbage, (Level::ReadUncommitted, &[place]), Vec::new(), note);
        built.anomalies.push(found);
    }
}

/// A bank's audit, a transaction that read every account before writing
/// any, reads the bank's total.
fn audit(built: &mut Built<'_>, place: usize) {
    let Some((accounts, total)) = &built.history.bank else { return };
    let txn = &built.history.txns[place];
    let mut read: BTreeMap<Key, i64> = BTreeMap::new();
    for op in &txn.ops {
        match op {
            Op::Read { key, amount, .. } => {
                read.entry(*key).or_insert(*amount);
            }
            Op::Write { .. } | Op::Append { .. } => break,
            Op::ReadList { .. } => {}
        }
    }
    if !accounts.iter().all(|a| read.contains_key(a)) {
        return;
    }
    let sum: i64 = accounts.iter().map(|a| read[a]).sum();
    if sum != *total {
        let note = format!("an audit read a total of {sum}, not {total}: {read:?}");
        let found = built.anomaly(Class::Total, (txn.level, &[place]), Vec::new(), note);
        built.anomalies.push(found);
    }
}
