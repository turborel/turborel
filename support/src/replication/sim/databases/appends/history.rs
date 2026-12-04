//! \[TOOL\] The history of a list-append workload, and its check. Each
//! transaction appends its own number, so an element of a list names the
//! transaction that appended it. A history is serializable when:
//!
//! - every element of a list was appended to it once, by a transaction not
//!   rolled back;
//! - every transaction committed, and every one whose commit failed but
//!   whose appends a list shows, shows all its appends, and read a prefix
//!   of each list it read;
//! - the transactions the lists show committed order with no cycle. One
//!   appended before another to a list comes first, one whose append a
//!   read saw comes before the reader, and a reader comes before the one
//!   whose append the list holds next after what it read.

use std::collections::{BTreeMap, BTreeSet};

/// A read or an append of a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Op {
    /// The list of a key, as read.
    Read(u64, Vec<u64>),
    /// The transaction's number appended to a key's list.
    Append(u64, u64),
}

/// How a transaction ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Committed.
    Committed,
    /// Rolled back before its commit was asked, or told rolled back by its
    /// commit (SQLSTATE class 40).
    Aborted,
    /// Its commit failed: committed or not.
    Unknown,
}

/// A transaction of the history.
#[derive(Debug, Clone)]
pub(super) struct Txn {
    /// Its number, the element it appends.
    pub(super) id: u64,
    /// Its reads and appends, in order.
    pub(super) ops: Vec<Op>,
    /// How it ended.
    pub(super) outcome: Outcome,
}

/// Checks `history` against `finals`, every key's list at the end.
///
/// # Errors
///
/// What is not serializable.
pub(super) fn check(history: &[Txn], finals: &BTreeMap<u64, Vec<u64>>) -> Result<(), String> {
    let by_id: BTreeMap<u64, &Txn> = history.iter().map(|t| (t.id, t)).collect();
    appended_once(&by_id, finals)?;
    let shown: BTreeSet<u64> = finals.values().flatten().copied().collect();
    let visible: Vec<&Txn> = history.iter().filter(|t| t.outcome == Outcome::Committed || shown.contains(&t.id)).collect();
    for txn in &visible {
        whole(txn, finals)?;
    }
    acyclic(&edges(&visible, finals))
}

/// Every element of each list appended to it once, by a transaction that
/// appended it there and was not rolled back.
fn appended_once(by_id: &BTreeMap<u64, &Txn>, finals: &BTreeMap<u64, Vec<u64>>) -> Result<(), String> {
    for (key, list) in finals {
        let mut seen = BTreeSet::new();
        for element in list {
            if !seen.insert(*element) {
                return Err(format!("key {key}: {element} appended twice: {list:?}"));
            }
            let Some(txn) = by_id.get(element) else { return Err(format!("key {key}: {element} appended by no transaction")) };
            if txn.outcome == Outcome::Aborted || !txn.ops.contains(&Op::Append(*key, *element)) {
                return Err(format!("key {key}: {element} shown, of a transaction {:?} with {:?}", txn.outcome, txn.ops));
            }
        }
    }
    Ok(())
}

/// A transaction the lists show committed shows each of its appends, and
/// read a prefix of each list it read.
fn whole(txn: &Txn, finals: &BTreeMap<u64, Vec<u64>>) -> Result<(), String> {
    let empty = Vec::new();
    for op in &txn.ops {
        match op {
            Op::Append(key, element) => {
                if !finals.get(key).unwrap_or(&empty).contains(element) {
                    return Err(format!("transaction {} ({:?}) lost its append to key {key}", txn.id, txn.outcome));
                }
            }
            Op::Read(key, read) => {
                let list = finals.get(key).unwrap_or(&empty);
                if !list.starts_with(read) {
                    return Err(format!("transaction {} read {read:?} of key {key}, no prefix of {list:?}", txn.id));
                }
            }
        }
    }
    Ok(())
}

/// The order the lists and reads give the transactions shown, as edges
/// from each to those that come after it.
fn edges(visible: &[&Txn], finals: &BTreeMap<u64, Vec<u64>>) -> BTreeMap<u64, BTreeSet<u64>> {
    let mut after: BTreeMap<u64, BTreeSet<u64>> = visible.iter().map(|t| (t.id, BTreeSet::new())).collect();
    let mut edge = |from: u64, to: u64| {
        if from != to {
            after.entry(from).or_default().insert(to);
            after.entry(to).or_default();
        }
    };
    for list in finals.values() {
        for pair in list.windows(2) {
            edge(pair[0], pair[1]);
        }
    }
    let empty = Vec::new();
    for txn in visible {
        for op in &txn.ops {
            let Op::Read(key, read) = op else { continue };
            if let Some(&last) = read.last() {
                edge(last, txn.id);
            }
            if let Some(&next) = finals.get(key).unwrap_or(&empty).get(read.len()) {
                edge(txn.id, next);
            }
        }
    }
    after
}

/// No cycle in `after`, by removing the transactions nothing comes before
/// until none is left.
fn acyclic(after: &BTreeMap<u64, BTreeSet<u64>>) -> Result<(), String> {
    let mut before: BTreeMap<u64, usize> = after.keys().map(|&id| (id, 0)).collect();
    for to in after.values().flatten() {
        *before.entry(*to).or_default() += 1;
    }
    let mut free: Vec<u64> = before.iter().filter(|(_, n)| **n == 0).map(|(&id, _)| id).collect();
    let mut removed = 0_usize;
    while let Some(id) = free.pop() {
        removed += 1;
        for to in after.get(&id).into_iter().flatten() {
            let n = before.entry(*to).or_default();
            *n -= 1;
            if *n == 0 {
                free.push(*to);
            }
        }
    }
    if removed == before.len() {
        return Ok(());
    }
    let cycle: Vec<u64> = before.iter().filter(|(_, n)| **n > 0).map(|(&id, _)| id).take(12).collect();
    Err(format!("the transactions order in a cycle, among {cycle:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transaction of `outcome` doing `ops`.
    fn txn(id: u64, outcome: Outcome, ops: Vec<Op>) -> Txn {
        Txn { id, ops, outcome }
    }

    /// Verifies: [DESIGN] RULES.md D57. A serial history passes. One whose
    /// reads order two transactions both ways, one losing a committed
    /// append, and one showing a rolled back append are refused.
    #[test]
    fn the_check_refuses_what_is_not_serializable() {
        let serial = [
            txn(1, Outcome::Committed, vec![Op::Append(0, 1)]),
            txn(2, Outcome::Committed, vec![Op::Read(0, vec![1]), Op::Append(0, 2)]),
            txn(3, Outcome::Unknown, vec![Op::Append(1, 3)]),
        ];
        let finals = BTreeMap::from([(0, vec![1, 2]), (1, vec![])]);
        check(&serial, &finals).unwrap();
        let crossed = [
            txn(1, Outcome::Committed, vec![Op::Append(0, 1), Op::Read(1, vec![])]),
            txn(2, Outcome::Committed, vec![Op::Append(1, 2), Op::Read(0, vec![])]),
        ];
        assert!(check(&crossed, &BTreeMap::from([(0, vec![1]), (1, vec![2])])).is_err(), "a write skew");
        assert!(check(&serial, &BTreeMap::from([(0, vec![1]), (1, vec![])])).is_err(), "a lost append");
        let aborted = [txn(1, Outcome::Aborted, vec![Op::Append(0, 1)])];
        assert!(check(&aborted, &BTreeMap::from([(0, vec![1])])).is_err(), "a rolled back append");
    }
}
