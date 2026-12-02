//! \[TOOL\] The direct serialization graph of a history (Adya §3.1.4,
//! RULES.md D1885). Its nodes are the committed transactions, and those
//! whose outcome is unknown that a committed one was seen to read from.
//! Its edges are the dependencies of Adya §3.1.3. Write-write runs from a
//! version's writer to the writer of a later version of the key.
//! Write-read runs from a version's writer to its reader. Read-write runs
//! from a version's reader to the writer of a later version. A version
//! order known only in part gives an edge to a later version rather than
//! the next one, which leaves every cycle and its count of read-write
//! edges as they are, since the versions between add a write-write path.
//!
//! Building it, the reads are checked too, for what Adya calls aborted
//! and intermediate reads (G1a, G1b) and for values no write made.

use std::collections::{BTreeMap, BTreeSet};

use super::anomaly::{Anomaly, Class, Edge, Kind};
use super::orders::{self, Orders};
use super::{History, Key, Level, Op, Outcome, Value};

/// A write of a history, where it is.
#[derive(Debug, Clone, Copy)]
pub(super) struct Written {
    /// The transaction's place in the history.
    pub(super) txn: usize,
    /// Whether it is the transaction's last write of its key.
    pub(super) last: bool,
    /// The amount written, of a register.
    pub(super) amount: i64,
}

/// An edge of the graph, between transactions by their places.
#[derive(Debug, Clone)]
pub(super) struct Arc {
    pub(super) from: usize,
    pub(super) to: usize,
    pub(super) kind: Kind,
    pub(super) key: Key,
    pub(super) before: Option<Value>,
    pub(super) after: Option<Value>,
    /// The level of the edge's reader, of a write-read or read-write edge.
    /// Of a write-write edge, the later writer's.
    pub(super) level: Level,
}

/// The graph of a history, and the anomalies found building it.
pub(super) struct Built<'h> {
    pub(super) history: &'h History,
    /// Of each transaction, whether it is in the graph.
    pub(super) committed: Vec<bool>,
    pub(super) edges: Vec<Arc>,
    pub(super) anomalies: Vec<Anomaly>,
}

impl Built<'_> {
    /// The edge `arc` as reported, its transactions named by number.
    pub(super) fn edge(&self, arc: &Arc) -> Edge {
        let txns = &self.history.txns;
        Edge { from: txns[arc.from].id, to: txns[arc.to].id, kind: arc.kind, key: arc.key, before: arc.before, after: arc.after }
    }

    /// An anomaly of `class` naming the transactions at `places`.
    pub(super) fn anomaly(&self, class: Class, (level, places): (Level, &[usize]), edges: Vec<Edge>, note: String) -> Anomaly {
        let mut named: Vec<usize> = Vec::new();
        for &place in places {
            if !named.contains(&place) {
                named.push(place);
            }
        }
        let txns = named.into_iter().map(|p| &self.history.txns[p]).map(|t| (t.id, t.session, t.level)).collect();
        Anomaly { class, level, edges, txns, note }
    }
}

/// The graph of `history`.
pub(super) fn build(history: &History) -> Built<'_> {
    let mut built = Built { history, committed: Vec::new(), edges: Vec::new(), anomalies: Vec::new() };
    let writes = writes(&mut built);
    built.committed = committed(history, &writes);
    orders::check_reads(&mut built, &writes);
    let orders = orders::build(&mut built, &writes);
    edges(&mut built, &writes, &orders);
    built
}

/// Every write of the history by key and value. A value written twice to a
/// key is garbage, as no read could tell which write it saw.
fn writes(built: &mut Built<'_>) -> BTreeMap<(Key, Value), Written> {
    let mut writes = BTreeMap::new();
    let mut twice = Vec::new();
    for (place, txn) in built.history.txns.iter().enumerate() {
        let mut last: BTreeMap<Key, Value> = BTreeMap::new();
        for op in &txn.ops {
            let (key, value, amount) = match op {
                Op::Write { key, value, amount } => (*key, *value, *amount),
                Op::Append { key, element } => (*key, *element, 0),
                Op::Read { .. } | Op::ReadList { .. } => continue,
            };
            last.insert(key, value);
            let earlier = writes.insert((key, value), Written { txn: place, last: false, amount });
            if earlier.is_some() {
                twice.push((place, key, value));
            }
        }
        for (key, value) in last {
            if let Some(w) = writes.get_mut(&(key, value)) {
                w.last = true;
            }
        }
    }
    for (place, key, value) in twice {
        let note = format!("key {key} was given the value {value} twice");
        let found = built.anomaly(Class::Garbage, (Level::ReadUncommitted, &[place]), Vec::new(), note);
        built.anomalies.push(found);
    }
    writes
}

/// The values a read saw, each with its key.
pub(super) fn seen(op: &Op) -> Vec<(Key, Value)> {
    match op {
        Op::Read { key, saw, .. } => saw.iter().map(|v| (*key, *v)).collect(),
        Op::ReadList { key, saw } => saw.iter().map(|v| (*key, *v)).collect(),
        Op::Write { .. } | Op::Append { .. } => Vec::new(),
    }
}

/// Which transactions are in the graph. A committed one is, an aborted one
/// is not, and one of unknown outcome is if a transaction in the graph
/// read what it wrote, as it then committed.
fn committed(history: &History, writes: &BTreeMap<(Key, Value), Written>) -> Vec<bool> {
    let mut committed: Vec<bool> = history.txns.iter().map(|t| t.outcome == Outcome::Committed).collect();
    let mut grown = true;
    while grown {
        grown = false;
        for (place, txn) in history.txns.iter().enumerate() {
            if !committed[place] {
                continue;
            }
            for w in txn.ops.iter().flat_map(seen).filter_map(|kv| writes.get(&kv)) {
                if history.txns[w.txn].outcome == Outcome::Unknown && !committed[w.txn] {
                    committed[w.txn] = true;
                    grown = true;
                }
            }
        }
    }
    committed
}

/// The edges, each kind once between two transactions, the first found.
fn edges(built: &mut Built<'_>, writes: &BTreeMap<(Key, Value), Written>, orders: &Orders) {
    let mut kept = BTreeSet::new();
    let mut arcs = Vec::new();
    let writer = |key: Key, value: Option<Value>| value.and_then(|v| writes.get(&(key, v))).map(|w| w.txn);
    for (key, before, after) in orders.pairs() {
        if let (Some(from), Some(to)) = (writer(key, before), writer(key, Some(after))) {
            let level = built.history.txns[to].level;
            arcs.push(Arc { from, to, kind: Kind::WriteWrite, key, before, after: Some(after), level });
        }
    }
    for (reader, txn) in built.history.txns.iter().enumerate().filter(|(p, _)| built.committed[*p]) {
        for (key, read) in txn.ops.iter().filter_map(orders::version_read) {
            if let Some(from) = writer(key, read) {
                arcs.push(Arc { from, to: reader, kind: Kind::WriteRead, key, before: read, after: read, level: txn.level });
            }
            for &later in orders.after(key, read) {
                if let Some(to) = writer(key, Some(later)) {
                    arcs.push(Arc { from: reader, to, kind: Kind::ReadWrite, key, before: read, after: Some(later), level: txn.level });
                }
            }
        }
    }
    for arc in arcs {
        let both = built.committed[arc.from] && built.committed[arc.to];
        let named = (arc.from, arc.to, arc.kind);
        if both && arc.from != arc.to && !kept.contains(&named) {
            kept.insert(named);
            built.edges.push(arc);
        }
    }
}
