//! \[DESIGN\] The lock waits counted, the index builds under way
//! (`Database::create_index`), which checkpoints wait for, and the indexes
//! due to be built again of their rows (RULES.md D4288).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::super::{Stop, Transactions, TxId};
use crate::error::Result;
use crate::sync::{lock, lock_builtin};

/// \[DESIGN\] (RULES.md D4288) Where the build again of an index of its
/// rows stands, as INDEXES tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rebuild {
    /// Due, the job not yet at it.
    Due,
    /// The job builds it now.
    Building,
    /// The job's last build of it failed, with this error. It is tried again.
    Failed(String),
}

impl Rebuild {
    /// Why an index so is not ready, as INDEXES tells it.
    pub(crate) fn reason(&self) -> String {
        match self {
            Rebuild::Due => "its graph is to be built again of its rows; approximate searches decline".to_owned(),
            Rebuild::Building => "its graph is being built again of its rows; approximate searches decline".to_owned(),
            Rebuild::Failed(e) => format!("its graph's build again of its rows failed and is tried again: {e}"),
        }
    }
}

/// The lock waits, and the index builds under way (`Database::create_index`),
/// which checkpoints wait for.
impl Transactions {
    /// How many transactions wait for others now.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the graph's lock is poisoned.
    pub(crate) fn waiting(&self) -> Result<usize> {
        Ok(lock(&self.waits_for)?.len())
    }

    /// Counts an index build under way, until `end_build`.
    pub(crate) fn begin_build(&self) {
        let mut builds = lock_builtin(&self.builds);
        *builds = builds.saturating_add(1);
    }

    /// An index build counted by `begin_build` ended.
    pub(crate) fn end_build(&self) {
        let mut builds = lock_builtin(&self.builds);
        *builds = builds.saturating_sub(1);
        self.built.notify_all();
    }

    /// Whether an index build is under way.
    pub(crate) fn building(&self) -> bool {
        *lock_builtin(&self.builds) > 0
    }

    /// Waits until no index build is under way.
    pub(crate) fn wait_for_builds(&self) {
        let mut builds = lock_builtin(&self.builds);
        while *builds > 0 {
            builds = self.built.wait(builds).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// The indexes due to be built again of their rows, and where each stands.
    pub(crate) fn rebuilds(&self) -> BTreeMap<String, Rebuild> {
        lock_builtin(&self.rebuilds).clone()
    }

    /// Where the build again of index `name` stands, if it is due.
    pub(crate) fn rebuild_of(&self, name: &str) -> Option<Rebuild> {
        lock_builtin(&self.rebuilds).get(name).cloned()
    }

    /// Notes index `name`'s build again as standing at `at`, or, for none,
    /// as done.
    pub(crate) fn note_rebuild(&self, name: &str, at: Option<Rebuild>) {
        let mut rebuilds = lock_builtin(&self.rebuilds);
        match at {
            Some(at) => rebuilds.insert(name.to_owned(), at),
            None => rebuilds.remove(name),
        };
    }

    /// Notes index `name`'s build again due, unless it is noted already.
    pub(crate) fn note_rebuild_due(&self, name: &str) {
        lock_builtin(&self.rebuilds).entry(name.to_owned()).or_insert(Rebuild::Due);
    }

    /// Forgets every build again noted, as a database that follows builds none.
    pub(crate) fn forget_rebuilds(&self) {
        lock_builtin(&self.rebuilds).clear();
    }

    /// \[DESIGN\] (RULES.md D4288) Has transaction `tx`, holding its
    /// table's lock for a build of the index rebuild job, yield to a
    /// definition of that table, which stops its fill by `stop` and waits
    /// for it to let go, until the guard returned is dropped. For no
    /// `stop`, it yields to none.
    pub(crate) fn yielding(&self, tx: TxId, stop: Option<Arc<Stop>>) -> Yielding<'_> {
        if let Some(stop) = stop {
            lock_builtin(&self.yielding).insert(tx, stop);
        }
        Yielding { txs: self, tx }
    }

    /// Whether every one of transactions `holders` yields to a definition,
    /// each of them that does stopped.
    pub(crate) fn yielded(&self, holders: impl Iterator<Item = TxId>) -> bool {
        let yielding = lock_builtin(&self.yielding);
        let mut all = true;
        for tx in holders {
            match yielding.get(&tx) {
                Some(stop) => stop.cancel(),
                None => all = false,
            }
        }
        all
    }
}

/// A transaction yielding to a definition of its table, until dropped
/// (`Transactions::yielding`).
pub(crate) struct Yielding<'t> {
    txs: &'t Transactions,
    tx: TxId,
}

impl Drop for Yielding<'_> {
    fn drop(&mut self) {
        lock_builtin(&self.txs.yielding).remove(&self.tx);
    }
}
