//! \[EXTENSION\] The transport, an extension point (RULES.md D57,
//! R-SAFE-3). It moves frames between replicas.

use std::sync::Arc;

use turborel::error::Result;

use crate::{Capabilities, Configuration, ReplicaId};

/// \[DESIGN\] The ticks a link of a transport over connections may hear
/// nothing before it is dropped and made again (RULES.md D1621). Its end
/// sends a heartbeat at each tick it sends nothing else, so a live link is
/// heard at every tick, and 4 lets three heartbeats in a row run late. It
/// is the most that leaves a link found dead made again within a view
/// timeout (`vr::VIEW_TIMEOUT_TICKS`, 10), before a backup gives its
/// primary up. The silence, a tick's wait, the server's attempt to connect
/// of 3 ticks, and a primary's heartbeat of 2 come to the 10.
pub const SILENT_TICKS: u64 = 4;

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
///
/// \[DESIGN\] A transport over connections, as the server's is, keeps
/// each link two-way and alive (RULES.md D1621). A link that hears nothing
/// from the other end for `SILENT_TICKS` ticks is dropped and made again,
/// the other member's name resolved afresh, so a member made again at a
/// new address is reached within a view timeout.
///
/// \[DESIGN\] A transport whose links offer capabilities, as the server's
/// does in each link's hello, sends a frame that needs one only to a member
/// whose link speaks it, and withholds it from one whose link does not, as
/// a frame lost (RULES.md D1680, D1681). It tells what each member's link
/// speaks (`capabilities`), so the consensus never asks a member for what
/// it cannot answer.
pub trait Transport: Send + Sync {
    /// Sends `frame` to `to`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `to` is no member, and -919 if the transport is closed.
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()>;
    /// \[DESIGN\] Sends `frame` as `send` does, its bytes shared, not
    /// copied. A frame sent to several members, or sent again, is then held
    /// once (RULES.md D3302). By default it is sent by `send`.
    ///
    /// # Errors
    ///
    /// As `send`.
    fn send_shared(&self, to: ReplicaId, frame: &Arc<[u8]>) -> Result<()> {
        self.send(to, frame)
    }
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
    /// \[DESIGN\] The capabilities the link to `member` speaks, the set
    /// both ends have, as its last hello agreed (RULES.md D1680). None
    /// while no hello has, so nothing is known of the member. By default
    /// none is known, for a transport whose links offer nothing, as a
    /// plug-in's, every frame then being sent as before.
    fn capabilities(&self, _member: ReplicaId) -> Option<Capabilities> {
        None
    }
    /// \[DESIGN\] Why its links fail to keep up with the replica's ticks,
    /// if they do, as a primary refusing a statement unconfirmed names it
    /// (RULES.md D4061). A transport that measures its links, as the
    /// server's does, tells the members whose round trips or handshakes
    /// near the time the ticks give, or whose attempts ran out. By default
    /// it tells none, for a transport that measures nothing.
    fn slow_links(&self) -> Option<String> {
        None
    }
}
