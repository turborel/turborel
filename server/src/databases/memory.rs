//! \[DESIGN\] The memory limit the databases a server serves follow
//! (RULES.md D2965). The process has one limit, as its container gives it,
//! and each database a budget of its own. So each follows an equal share
//! of the limit, the limit over the databases served, the default among
//! them. As one is opened or closed, the shares of the others change, and
//! each takes its own as its job next reads it, within the second.
//! MEMORY.LIMIT_BYTES set on a database gives it a limit of its own in
//! place of its share.

use std::sync::{Arc, PoisonError, Weak};

use turborel::db::Database;
use turborel::error::Result;
use turborel::memory::LimitSource;

use super::{Databases, Registry, State};

/// A database's share of the limit a source gives the process.
struct Share {
    source: Arc<dyn LimitSource>,
    /// The databases served, counted as the share is read.
    registry: Weak<Registry>,
}

impl LimitSource for Share {
    fn limit(&self) -> Result<Option<usize>> {
        self.bound().map(|(limit, _)| limit)
    }

    fn kind(&self) -> &'static str {
        self.source.kind()
    }

    /// The share of the source's limit, shown as what bounds the whole
    /// (RULES.md D3700).
    fn bound(&self) -> Result<(Option<usize>, &'static str)> {
        let (whole, kind) = self.source.bound()?;
        let served = self.registry.upgrade().map_or(1, |registry| Databases(registry).served_beside().len().saturating_add(1));
        Ok((whole.map(|bytes| bytes.checked_div(served).unwrap_or(bytes)), kind))
    }

    fn give_back(&self) {
        self.source.give_back();
    }
}

impl Databases {
    /// \[DESIGN\] Has the default database and each served beside it, now
    /// and from now on, follow an equal share of the memory limit `source`
    /// gives the process, as `turboreld` gives its container's (RULES.md
    /// D2965). A database that cannot follow, as one closing, is passed by.
    ///
    /// # Errors
    ///
    /// As the default's following fails, as once it is closed.
    pub fn follow_memory(&self, source: Arc<dyn LimitSource>) -> Result<()> {
        let share: Arc<dyn LimitSource> = Arc::new(Share { source, registry: Arc::downgrade(&self.0) });
        *self.0.memory.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&share));
        for db in self.served_beside() {
            drop(db.follow_memory(Arc::clone(&share)));
        }
        self.0.home.follow_memory(share)
    }

    /// Has `db`, served from now on and counted among those served, follow
    /// its share of the limit the server follows, if it follows one. One
    /// that cannot is passed by, as it is served all the same.
    pub(super) fn share_memory(&self, db: &Database) {
        let share = self.0.memory.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(share) = share {
            drop(db.follow_memory(share));
        }
    }

    /// The databases served beside the default, open now.
    pub(super) fn served_beside(&self) -> Vec<Database> {
        let entries = self.entries();
        entries
            .values()
            .filter_map(|e| match &e.state {
                State::Open(served) => Some(served.db.clone()),
                State::Closed | State::Failed(_) | State::Busy(_) => None,
            })
            .collect()
    }
}
