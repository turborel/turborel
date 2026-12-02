//! Transactions of a toy store over each group's log, in a run of many
//! groups, recorded as a history and checked (RULES.md D1884). Each group
//! holds its own keys, as a range would, of one of the three workloads.
//! A transaction is one record its group's primary appends, its reads
//! answered by the records committed before it, so the committed log is
//! a serial history of what committed. A record committed twice, lost
//! or reordered shows as a value written twice, a list holding an element
//! twice or a cycle. The page service is fed from the same replay.

use std::collections::BTreeMap;

use super::super::Rng;
use crate::history::workloads::{Spec, Step, Workload};
use crate::history::{History, Key, Level, Op, Outcome, Txn, Value};

/// The keys of each group.
pub(super) const KEYS: u64 = 4;
/// What each bank account holds at first.
const EACH: i64 = 100;
/// The bits of a value below its group's number, so values are unique
/// across groups.
const VALUE_BITS: u32 = 40;
/// What every transaction record begins with.
const TXN: &str = "txn";

/// The client of one group, making its transactions.
pub(super) struct Client {
    group: u64,
    spec: Spec,
    rng: Rng,
    next: u64,
    values: Value,
    /// Every transaction appended, by number, with its record.
    pub(super) sent: BTreeMap<u64, Vec<u8>>,
}

/// The workload of group `group`, the three in turn.
fn workload(group: u64) -> Workload {
    match group % 3 {
        0 => Workload::ListAppend { keys: KEYS },
        1 => Workload::Register { keys: KEYS },
        _ => Workload::Bank { accounts: KEYS, each: EACH },
    }
}

impl Client {
    /// The client of group `group`.
    pub(super) fn new(group: usize, rng: Rng) -> Client {
        let group = u64::try_from(group).unwrap();
        let spec = Spec {
            workload: workload(group),
            sessions: 1,
            txns: 0,
            writers: Level::Serializable,
            readers: Level::Serializable,
            rollbacks: 0,
        };
        Client { group, spec, rng, next: 0, values: 0, sent: BTreeMap::new() }
    }

    /// The group's first key.
    fn base(&self) -> Key {
        self.group * KEYS
    }

    /// A new value.
    fn value(&mut self) -> Value {
        self.values += 1;
        (self.group << VALUE_BITS) | self.values
    }

    /// The next transaction's record, noted as sent.
    pub(super) fn record(&mut self) -> Vec<u8> {
        self.next += 1;
        let plan = self.spec.plan(&mut self.rng);
        let mut text = format!("{TXN} {} {}", self.group, self.next);
        let base = self.base();
        for step in plan.steps {
            let part = match step {
                Step::Read(k) => format!(" r{}", base + k),
                Step::Write(k) => format!(" w{}={}", base + k, self.value()),
                Step::ReadList(k) => format!(" l{}", base + k),
                Step::Append(k) => format!(" a{}={}", base + k, self.value()),
                Step::Add(k, by) => format!(" d{}={by}={}", base + k, self.value()),
            };
            text.push_str(&part);
        }
        self.sent.insert(self.next, text.clone().into_bytes());
        text.into_bytes()
    }

    /// What each key holds at first.
    pub(super) fn initial(&self) -> BTreeMap<Key, i64> {
        self.spec.workload.initial().into_iter().map(|(k, a)| (k + self.base(), a)).collect()
    }

    /// The group's history from its committed log replayed. Each
    /// transaction sent and not committed is of unknown outcome.
    pub(super) fn history(&self, truth: &Truth) -> History {
        let mut txns = truth.txns.clone();
        for (id, record) in &self.sent {
            if !txns.iter().any(|t| t.id == *id) {
                let mut lost = Truth::new(BTreeMap::new());
                let ops = lost.apply(record).map(|t| t.ops).unwrap_or_default();
                let writes = ops.into_iter().filter(|op| matches!(op, Op::Write { .. } | Op::Append { .. })).collect();
                txns.push(Txn { id: *id, session: self.group, level: Level::Serializable, outcome: Outcome::Unknown, ops: writes });
            }
        }
        let bank = self.spec.workload.bank().map(|(keys, total)| (keys.into_iter().map(|k| k + self.base()).collect(), total));
        History { txns, orders: BTreeMap::new(), bank }
    }
}

/// A group's committed log replayed. It holds the transactions as they
/// committed, the writes of each position, and each key's versions.
#[derive(Debug, Clone, Default)]
pub(super) struct Truth {
    registers: BTreeMap<Key, (Option<Value>, i64)>,
    lists: BTreeMap<Key, Vec<Value>>,
    initial: BTreeMap<Key, i64>,
    /// The transactions committed, in log order.
    pub(super) txns: Vec<Txn>,
    /// Of each position from the first, the keys and values it wrote.
    pub(super) writes: Vec<Vec<(Key, Value)>>,
}

impl Truth {
    /// The replay of a log whose keys hold `initial` at first.
    pub(super) fn new(initial: BTreeMap<Key, i64>) -> Truth {
        Truth { initial, ..Truth::default() }
    }

    /// Positions replayed.
    pub(super) fn len(&self) -> usize {
        self.writes.len()
    }

    /// Replays `log` past what was replayed.
    pub(super) fn follow(&mut self, log: &[Vec<u8>]) {
        for record in log.iter().skip(self.writes.len()) {
            let txn = self.apply(record);
            let written = txn.iter().flat_map(|t| t.ops.iter()).filter_map(written).collect();
            self.writes.push(written);
            self.txns.extend(txn);
        }
    }

    /// The value of `key` as of position `at`, and the position that wrote
    /// it, none before any write.
    pub(super) fn at(&self, key: Key, at: usize) -> Option<(usize, Value)> {
        let upto = self.writes.iter().take(at).enumerate();
        upto.filter_map(|(p, w)| w.iter().rev().find(|(k, _)| *k == key).map(|(_, v)| (p + 1, *v))).next_back()
    }

    /// Applies one record, giving its transaction as committed, if it is
    /// one.
    fn apply(&mut self, record: &[u8]) -> Option<Txn> {
        let text = String::from_utf8_lossy(record);
        let mut parts = text.split(' ');
        if parts.next() != Some(TXN) {
            return None;
        }
        let session: u64 = parts.next()?.parse().ok()?;
        let id: u64 = parts.next()?.parse().ok()?;
        let mut read: BTreeMap<Key, i64> = BTreeMap::new();
        let ops = parts.filter_map(|part| self.op(part, &mut read)).collect();
        Some(Txn { id, session, level: Level::Serializable, outcome: Outcome::Committed, ops })
    }

    /// The operation `part` encodes, carried out.
    fn op(&mut self, part: &str, read: &mut BTreeMap<Key, i64>) -> Option<Op> {
        let (kind, rest) = part.split_at_checked(1)?;
        let mut fields = rest.split('=');
        let key: Key = fields.next()?.parse().ok()?;
        let numbers: Vec<i64> = fields.filter_map(|f| f.parse().ok()).collect();
        let value = numbers.last().and_then(|v| Value::try_from(*v).ok()).unwrap_or(0);
        let initial = self.initial.get(&key).copied().unwrap_or(0);
        let register = self.registers.entry(key).or_insert((None, initial));
        match kind {
            "r" => {
                read.insert(key, register.1);
                Some(Op::Read { key, saw: register.0, amount: register.1 })
            }
            "w" => {
                *register = (Some(value), 0);
                Some(Op::Write { key, value, amount: 0 })
            }
            "d" => {
                let amount = read.get(&key).copied().unwrap_or(register.1) + numbers.first().copied().unwrap_or(0);
                *register = (Some(value), amount);
                Some(Op::Write { key, value, amount })
            }
            "l" => Some(Op::ReadList { key, saw: self.lists.get(&key).cloned().unwrap_or_default() }),
            "a" => {
                self.lists.entry(key).or_default().push(value);
                Some(Op::Append { key, element: value })
            }
            _ => None,
        }
    }
}

/// The key and value `op` wrote, if it wrote.
fn written(op: &Op) -> Option<(Key, Value)> {
    match op {
        Op::Write { key, value, .. } => Some((*key, *value)),
        Op::Append { key, element } => Some((*key, *element)),
        Op::Read { .. } | Op::ReadList { .. } => None,
    }
}
