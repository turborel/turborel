//! \[EXTENSION\] (RULES.md D3788) The seam between a spanning database and
//! the server that links its ranges. The core knows no network (RULES.md
//! D57). A server registers a `Ranger` on a compute node's database, which
//! names the node's own range, keeps what it learned of the ranges' bounds
//! and its hybrid clock, and opens a `BranchLink` to the writer of another
//! range. The core writes and reads the link's messages (`span/wire.rs`),
//! and the server moves them undecoded. A writer serves a branch through
//! `Database::serve_branch`.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use super::RangeMap;
use crate::error::Result;

/// \[EXTENSION\] The link to one range's writer, carrying one branch's
/// messages each way, whole and in order. The link is closed as it is
/// dropped, which rolls back the branch on the writer unless it is
/// prepared.
pub trait BranchLink: Send + Sync {
    /// Sends `message` to the other side.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost.
    fn send(&self, message: Vec<u8>) -> Result<()>;

    /// The next message from the other side, waiting up to `wait` for one.
    /// None if none came within it.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost or the other side closed it.
    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>>;
}

/// \[EXTENSION\] What a compute node of a spanning database knows of its
/// ranges, and how it reaches their writers.
pub trait Ranger: Send + Sync {
    /// The range the node writes.
    fn own(&self) -> u64;

    /// What the node learned of the ranges' bounds.
    fn map(&self) -> Arc<RangeMap>;

    /// Opens a link to the writer of `range` for one branch.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if no writer of it can be reached.
    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>>;

    /// The node's hybrid clock reading, later than any before (RULES.md
    /// D3779).
    fn now(&self) -> u64;

    /// Moves the node's hybrid clock past `at`, a reading another node
    /// sent.
    fn saw(&self, at: u64);
}

/// \[DESIGN\] The ranger registered, if one is, shared by every state of a
/// database (`Jobs::ranging`).
#[derive(Default)]
pub(crate) struct Ranging {
    ranger: RwLock<Option<Arc<dyn Ranger>>>,
}

impl Ranging {
    /// Registers `ranger`, in place of any before it.
    pub(crate) fn set(&self, ranger: Option<Arc<dyn Ranger>>) {
        *self.ranger.write().unwrap_or_else(PoisonError::into_inner) = ranger;
    }

    /// The ranger, if one is registered.
    pub(crate) fn get(&self) -> Option<Arc<dyn Ranger>> {
        self.ranger.read().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
