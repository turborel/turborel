//! \[EXTENSION\] A range made new joins its spanning database's chain
//! holding the chain's catalog, and holds it until it takes its keys
//! (RULES.md D4240, D4241). The range giving keys closes its bounds lock,
//! so no definition is open on it, names the new range its peer, logged,
//! and only then sends its catalog. From then on each definition run over
//! the chain reaches the new range as the source's peer (RULES.md D4242),
//! so the catalog it took stays the chain's while the rows are copied,
//! and after a crash, until the hand-off is run again. A new range asked a
//! definition before it took any catalog runs none, as the catalog it then
//! takes holds it. At the cutover, both bounds locks closed, the two
//! ranges' catalogs are compared by fingerprint (RULES.md D4241), and a
//! hand-off whose target holds another is undone, never committed.
//!
//! The catalog is copied and then followed by each change, as the rows
//! are copied and then followed by the log (Das, Nishimura, Agrawal and
//! El Abbadi, "Albatross: Lightweight Elasticity in Shared Storage
//! Databases for the Cloud using Live Data Migration", VLDB 2011).

use std::time::Duration;

use super::control::Control;
use crate::db::snapshot::Snapshot;
use crate::db::{Database, State};
use crate::error::{Code, Result, SqlError};
use crate::settings::LOCKS_TIMEOUT_MS;
use crate::span::Bounds;

/// The error of a hand-off whose target holds a catalog other than the
/// chain's.
fn drifted(range: u64, code: Code, then: &str) -> SqlError {
    SqlError::new(code, format!("[EXTENSION] RULES.md D4241: range {range} holds a catalog other than its chain's, {then}"))
}

/// How long a bounds lock waits to close, LOCKS.TIMEOUT_MS, with no end
/// for 0.
pub(super) fn lock_wait(st: &State) -> Duration {
    Duration::from_millis(u64::try_from(st.settings.integer(LOCKS_TIMEOUT_MS)).ok().filter(|ms| *ms > 0).unwrap_or(u64::MAX))
}

impl Database {
    /// \[EXTENSION\] The fingerprint of what every range of a spanning
    /// database holds alike, its definitions, privileges, users and roles
    /// (RULES.md D4241).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or a thread panicked
    /// holding its sequences' counters.
    pub fn catalog_fingerprint(&self) -> Result<u64> {
        Ok(Snapshot::of(&*self.snapshot()?)?.fingerprint())
    }

    /// Has the range `to`, never given bounds, join the chain as `own`'s
    /// peer. This range's bounds lock is closed a moment, so no definition
    /// is open here, `own` is logged naming `to` its peer, and this range's
    /// catalog is sent, which `to` takes (RULES.md D4240).
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if the bounds lock could not close within
    /// LOCKS.TIMEOUT_MS. The log's; the target's, taking the catalog.
    pub(super) fn join_chain(&self, st: &State, own: &mut Bounds, (to, control): (u64, &Control)) -> Result<()> {
        let idle = || st.tx.branches.listed().is_empty();
        let _closed = st.jobs.ranging().gate().close(lock_wait(st), &idle)?;
        own.peer = to;
        self.set_span_bounds(own.clone())?;
        control.adopt(self.catalog_image()?)
    }

    /// Whether the range `control` reaches, `to`, holds this range's
    /// catalog, by fingerprint (RULES.md D4241). `code` and `then` say how
    /// a hand-off that finds it holds another is refused.
    ///
    /// # Errors
    ///
    /// The error of `code` if it holds another. As `catalog_fingerprint`;
    /// the target's, as asked.
    pub(super) fn holds_our_catalog(&self, (to, control): (u64, &Control), code: Code, then: &str) -> Result<()> {
        if control.fingerprint()? == self.catalog_fingerprint()? { Ok(()) } else { Err(drifted(to, code, then)) }
    }
}
