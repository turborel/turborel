//! A history store over a cluster's ranges, for the history checker
//! (RULES.md D3792, D3109). With the feature `client`. Each session's
//! transaction is a transaction of the ranges client, SQL on a connection
//! of its own to a node that coordinates it over every range its keys
//! reach. A register's value is written as the value and its amount, a
//! list's as its elements, each followed by a comma. Keys `r<k>` are
//! registers, `l<k>` lists.

use std::collections::BTreeMap;
use std::sync::Arc;

use turborel_client::ranges::{RangeError, Ranges, Txn};

use crate::history::workloads::Workload;
use crate::history::{Key, Level, Outcome, Refused, Store, Value};

/// A history store over ranges.
pub struct RangesStore {
    ranges: Arc<Ranges>,
    txns: BTreeMap<u64, Txn>,
    /// Whether only conflicts may refuse an operation; else a node's
    /// failure may too, as under faults.
    strict: bool,
}

impl RangesStore {
    /// A store over `ranges`, whose KV is made, holding `workload`'s keys
    /// before any write. Under faults unless `strict`.
    ///
    /// # Panics
    ///
    /// If the keys cannot be written.
    pub fn new(ranges: Arc<Ranges>, workload: &Workload, strict: bool) -> RangesStore {
        let mut txn = ranges.begin();
        for (key, amount) in workload.initial() {
            txn.put(&format!("r{key}"), &format!(":{amount}"));
        }
        txn.commit().unwrap();
        RangesStore { ranges, txns: BTreeMap::new(), strict }
    }

    /// `e` as a refusal. Strict, anything but a conflict fails the test.
    fn refused(&self, e: &RangeError) -> Refused {
        assert!(!self.strict || matches!(e, RangeError::Conflict(_)), "an unexpected failure: {e}");
        Refused(e.to_string())
    }

    /// The transaction of `session`.
    fn txn(&mut self, session: u64) -> &mut Txn {
        self.txns.get_mut(&session).unwrap()
    }

    /// What `key` holds in `session`'s transaction.
    fn get(&mut self, session: u64, key: &str) -> Result<Option<String>, Refused> {
        let got = self.txn(session).get(key);
        got.map_err(|e| self.refused(&e))
    }
}

impl Store for RangesStore {
    fn begin(&mut self, session: u64, _level: Level) -> Result<(), Refused> {
        self.txns.insert(session, self.ranges.begin());
        Ok(())
    }

    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused> {
        let Some(text) = self.get(session, &format!("r{key}"))? else { return Ok((None, 0)) };
        let (value, amount) = text.split_once(':').unwrap_or((text.as_str(), "0"));
        Ok((value.parse().ok(), amount.parse().unwrap_or_default()))
    }

    fn write(&mut self, session: u64, key: Key, (value, amount): (Value, i64)) -> Result<(), Refused> {
        self.txn(session).put(&format!("r{key}"), &format!("{value}:{amount}"));
        Ok(())
    }

    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused> {
        let held = self.get(session, &format!("l{key}"))?.unwrap_or_default();
        Ok(held.split(',').filter(|e| !e.is_empty()).map(|e| e.parse().unwrap()).collect())
    }

    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused> {
        let name = format!("l{key}");
        let held = self.get(session, &name)?.unwrap_or_default();
        self.txn(session).put(&name, &format!("{held}{element},"));
        Ok(())
    }

    fn commit(&mut self, session: u64) -> Outcome {
        match self.txns.remove(&session).unwrap().commit() {
            Ok(()) => Outcome::Committed,
            Err(RangeError::Unknown(_)) => Outcome::Unknown,
            Err(e) => {
                self.refused(&e);
                Outcome::Aborted
            }
        }
    }

    fn abort(&mut self, session: u64) {
        if let Some(txn) = self.txns.remove(&session) {
            txn.rollback();
        }
    }
}
