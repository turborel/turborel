//! \[EXTENSION\] The transport, an extension point (RULES.md D57,
//! R-SAFE-3). It moves frames between replicas.

use turborel::error::Result;

use crate::{Configuration, ReplicaId};

/// \[EXTENSION\] Moves frames between the replicas of a group. The server
/// moves them over TCP with mutual TLS (`turborel-server`'s
/// `replication/net.rs`), and tests over the simulator's network
/// (`turborel-test-support`).
///
/// The contract tests of `turborel-test-support` check this contract for
/// every implementation.
/// * `members` lists every replica of the group, this one included, in
///   order, each once.
/// * `send` to a member returns without waiting for the frame to arrive.
///   The frame may be lost, delayed, duplicated or reordered, and the
///   consensus sends again what it needs. It arrives, if it does, with the
///   bytes sent, credited to this replica.
/// * `send` to a replica that is no member is refused (SQLCODE -910).
/// * Methods may be called from several threads at once.
pub trait Transport: Send + Sync {
    /// Sends `frame` to `to`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `to` is no member, and -919 if the transport is closed.
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()>;
    /// The members of the group, as the transport links them now.
    fn members(&self) -> Vec<ReplicaId>;
    /// \[EXTENSION\] The group reconfigured to `configuration` [VRR §7]. The
    /// members named are linked by their addresses, and those not named are
    /// let go. By default it does nothing, for a transport whose members
    /// are fixed, as a simulator's.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a member's address is malformed.
    fn reconfigure(&self, _configuration: &Configuration) -> Result<()> {
        Ok(())
    }
}
