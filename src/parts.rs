//! \[EXTENSION\] The parts of a query run on the members of its replica group
//! (RULES.md D1511 to D1519). Every member of a group holds the whole
//! database (RULES.md D57), so a part of a plan the planner marked parallel
//! (RULES.md D291) can run some of its morsels (RULES.md D290) on members
//! that have applied the log through the statement's snapshot, its rows
//! streamed back to the node that asked, which gathers them as its own
//! threads' (`exec/parallel/remote.rs`). No data moves and nothing is
//! resharded, and writes stay with the primary.
//!
//! The core knows no network, as it knows no consensus (RULES.md D57). A
//! server registers a `Spreader`, which names the members a part may go to
//! and opens a `PartLink` to one. The core writes and reads the link's
//! messages (`parts/wire.rs`), and the server moves them undecoded, over
//! the replication link's mutual TLS (`server/src/replication/parts.rs`).
//! A member serves a part through `Database::serve_part`, as the asking
//! session's authorization identifier and never its own
//! (`parts/asked.rs`).

pub(crate) mod asked;
#[cfg(feature = "test-hooks")]
pub mod behind;
pub mod wire;

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use crate::error::Result;

/// \[EXTENSION\] A member of the group a part may run on, as the server
/// knows it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    /// Its number in the group (REPLICATION.MEMBERS).
    pub id: u32,
    /// \[EXTENSION\] (RULES.md D1518) The threads its executor runs a part
    /// on, its EXECUTOR.WORKERS as it stated them when its link opened,
    /// None if it stated none. A later change of its setting is stated on
    /// its next link, and a member never gives a part more threads than
    /// its own setting allows, whatever it stated.
    pub threads: Option<u32>,
}

/// \[EXTENSION\] (RULES.md D1515) The link to one member, carrying one
/// part's messages each way. Messages are the core's bytes
/// (`parts/wire.rs`), whole, in order. The link is closed as it is
/// dropped, which ends the part on the member.
pub trait PartLink: Send + Sync {
    /// Sends `message` to the member, waiting while its queue is full.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost.
    fn send(&self, message: Vec<u8>) -> Result<()>;

    /// The next message from the member, waiting up to `wait` for one.
    /// None if none came within it.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost or the member closed it.
    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>>;
}

/// \[EXTENSION\] (RULES.md D1515) What a node knows of its group's members
/// for its parts, and how it reaches them. The server registers one on a
/// replica's database (`Database::set_spreader`).
pub trait Spreader: Send + Sync {
    /// The other members linked now, which a part may go to, in the order
    /// of their numbers.
    fn members(&self) -> Vec<Member>;

    /// Opens a link to `member` for one part.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the member cannot be reached.
    fn open(&self, member: Member) -> Result<Box<dyn PartLink>>;
}

/// \[DESIGN\] The spreader registered, if one is, shared by every state of
/// a database (`Jobs::spreading`).
#[derive(Default)]
pub(crate) struct Spreading {
    spreader: RwLock<Option<Arc<dyn Spreader>>>,
}

impl Spreading {
    /// Registers `spreader`, in place of any before it.
    pub(crate) fn set(&self, spreader: Option<Arc<dyn Spreader>>) {
        *self.spreader.write().unwrap_or_else(PoisonError::into_inner) = spreader;
    }

    /// The spreader, if one is registered.
    pub(crate) fn get(&self) -> Option<Arc<dyn Spreader>> {
        self.spreader.read().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
