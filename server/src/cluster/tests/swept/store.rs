//! The history workloads as SQL sessions of the simulated cluster
//! (RULES.md D1888, D4231). Each transaction begins on a node the seed
//! draws, and reads and writes registers `R (K, V, A)` and lists
//! `L (K, V)` of a spanning database whose keys three ranges hold, as
//! the core's history tests run them over one database. The world turns
//! once between two statements. A commit refused for a conflict rolled
//! back; one that failed otherwise, or whose node was killed, is in
//! doubt, and committed if any transaction saw what it wrote.
//!
//! The final reads of the history run once the faults stop and every
//! range has a node and no branch prepared, so they read what the
//! cluster settled on.

use std::collections::BTreeMap;

use turborel::db::Session;
use turborel::error::{Code, SqlError};
use turborel_test_support::history::{Key, Level, Outcome, Refused, Store, Value};

use super::cluster::Cluster;
use super::world::RANGES;

/// The most octets a list's text holds.
pub(super) const LIST_TEXT: u32 = 32_767;

/// A session's transaction, as the node it began on and its session there.
type Open = (u64, Session);

/// \[TOOL\] The cluster as a store of histories.
pub(super) struct Swept<'c> {
    cluster: &'c Cluster,
    sessions: BTreeMap<u64, Open>,
    /// The transactions begun, the final reads' last.
    begun: u64,
    /// The transactions of the workload, past which the final reads begin.
    txns: u64,
    /// Whether the cluster settled for the final reads.
    pub(super) settled: bool,
    /// Each refusal, by its session, for a check that fails.
    pub(super) refused: Vec<(u64, String)>,
}

/// The number `text` reads, or a refusal if it reads none.
fn number<T: std::str::FromStr>(text: Option<&String>) -> Result<T, Refused> {
    text.and_then(|t| t.parse().ok()).ok_or_else(|| Refused(format!("no number read: {text:?}")))
}

/// A refusal of `e`.
fn refused(e: &SqlError) -> Refused {
    Refused(format!("{:?}: {}", e.code, e.msg))
}

impl<'c> Swept<'c> {
    /// The store of `cluster`, whose workload runs `txns` transactions.
    pub(super) fn new(cluster: &'c Cluster, txns: u64) -> Swept<'c> {
        Swept { cluster, sessions: BTreeMap::new(), begun: 0, txns, settled: false, refused: Vec::new() }
    }

    /// Runs `work` in `session`'s transaction on its node, if the node is
    /// alive, then turns the world.
    fn on<T>(&mut self, session: u64, work: impl FnOnce(&Session) -> Result<T, SqlError>) -> Result<T, Refused> {
        let Some((node, s)) = self.sessions.get(&session) else { return Err(Refused("no transaction".into())) };
        let done = if self.cluster.alive(*node) {
            self.cluster.within(*node, || work(s)).map_err(|e| refused(&e))
        } else {
            Err(Refused("its node was killed".into()))
        };
        if let Err(Refused(why)) = &done {
            self.refused.push((session, why.clone()));
            self.end(session);
        }
        self.cluster.turn();
        done
    }

    /// Ends `session`'s transaction, as the driver rolls back one refused.
    fn end(&mut self, session: u64) {
        if let Some((node, s)) = self.sessions.remove(&session) {
            let alive = self.cluster.alive(node);
            self.cluster.within(node, || {
                if alive {
                    // A rollback that fails leaves the transaction to its
                    // session's end, which rolls it back as it drops.
                    drop(s.rollback());
                }
                drop(s);
            });
        }
    }

    /// The one row of `query` in `session`, each value as text.
    fn row(&mut self, session: u64, query: &str) -> Result<Vec<Option<String>>, Refused> {
        self.on(session, |s| {
            let mut cursor = s.open_cursor(query)?;
            let row = cursor.fetch()?.ok_or_else(|| SqlError::new(Code::Api, format!("[TOOL] no row: {query}")))?;
            Ok(row.iter().map(|v| (!v.is_null()).then(|| v.to_string().trim().to_owned())).collect())
        })
    }

    /// Runs `sql` in `session`.
    fn change(&mut self, session: u64, sql: &str) -> Result<(), Refused> {
        self.on(session, |s| s.run(sql).map(drop))
    }
}

impl Store for Swept<'_> {
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused> {
        self.end(session);
        self.begun = self.begun.saturating_add(1);
        if self.begun > self.txns && !self.settled {
            self.settled = self.cluster.settle();
        }
        let range = RANGES[usize::try_from(self.cluster.world.draw(3)).unwrap_or(0)];
        let Some(node) = self.cluster.node(range) else {
            let why = format!("range {range} has no node up");
            self.refused.push((session, why.clone()));
            return Err(Refused(why));
        };
        let s = self.cluster.within(node.id, || node.db.session("APP"));
        self.sessions.insert(session, (node.id, s));
        self.change(session, &format!("SET TRANSACTION ISOLATION LEVEL {}", level.sql()))
    }

    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused> {
        let row = self.row(session, &format!("SELECT V, A FROM R WHERE K = {key}"))?;
        let value = row.first().cloned().flatten().map(|v| number(Some(&v))).transpose()?;
        Ok((value, number(row.get(1).and_then(Option::as_ref))?))
    }

    fn write(&mut self, session: u64, key: Key, (value, amount): (Value, i64)) -> Result<(), Refused> {
        self.change(session, &format!("UPDATE R SET V = {value}, A = {amount} WHERE K = {key}"))
    }

    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused> {
        let row = self.row(session, &format!("SELECT V FROM L WHERE K = {key}"))?;
        let text = row.first().cloned().flatten().unwrap_or_default();
        text.split(',').filter(|e| !e.is_empty()).map(|e| number(Some(&e.to_string()))).collect()
    }

    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused> {
        self.change(session, &format!("UPDATE L SET V = V || '{element},' WHERE K = {key}"))
    }

    /// A commit refused as a conflict rolled back. Any other failure, or
    /// a node killed as it commits, leaves it in doubt.
    fn commit(&mut self, session: u64) -> Outcome {
        let outcome = match self.on(session, Session::commit) {
            Ok(()) => Outcome::Committed,
            Err(Refused(why)) => {
                if why.starts_with(&format!("{:?}", Code::Conflict)) {
                    Outcome::Aborted
                } else {
                    Outcome::Unknown
                }
            }
        };
        self.end(session);
        outcome
    }

    fn abort(&mut self, session: u64) {
        self.end(session);
    }
}
