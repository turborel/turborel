//! \[DESIGN\] The memory a server's connections take, charged against the
//! budget of the database each logs in to, and what is sized of it
//! (RULES.md D3910). A connection's thread keeps copies of the pages it
//! reads, its inner nodes' and its leaves' (D502, D858), and buffers of
//! its values and its wire. Past what the memory limit holds, connections
//! taken would have the process killed by its container, so each is
//! charged its footprint as it logs in, and one the budget cannot hold is
//! refused, as one past SERVER.MAX_CONNECTIONS is.
//!
//! The default of the server's limit of connections follows the memory
//! limit, as the pool's and the budget's do (D3701). Their charges may take
//! half the budget, so the default is the connections half the budget
//! holds, at least a few and at most the server's own default. The pool
//! keeps its quarter of the limit only where it fits beside the charges of
//! that many connections and a sixth of the budget for work areas and
//! caches. Otherwise it shrinks to what is left, to no less than a
//! sixteenth of the budget.

use super::budget_of;
use crate::engine::tree::leaves::COPIES_BYTES;

/// \[DESIGN\] The buffers a connection's thread keeps beside its copies, of
/// the values its changes put, of its probes and its scans (64 KiB each,
/// `engine/tree`), and of its wire, a batch of rows (64 KiB).
const BUFFER_BYTES: usize = 4 << 16_u32;
/// \[DESIGN\] The bytes a connection is charged as it logs in, its thread's
/// copies of pages of the default size and its buffers, 3.25 MiB. Measured,
/// a connection held 2.7 to 4.4 MB from 16 clients to 64 (D3704), and about
/// 3 MB at 256.
pub const CONNECTION_BYTES: usize = COPIES_BYTES.saturating_add(BUFFER_BYTES);
/// What a connection's charge is listed as in the budget's reservations.
pub const CONNECTION_CHARGE: &str = "connection";
/// \[DESIGN\] The connections' charges may take one part in two of the
/// budget.
const CONNECTIONS_PART: usize = 2;
/// \[DESIGN\] The fewest connections a limit's default allows, so a server
/// under the least limit still takes an operator and a few clients.
const LEAST_CONNECTIONS: usize = 4;
/// \[DESIGN\] The budget kept beside the pool and the connections, for the
/// work areas and caches, one part in six.
const ROOM_PART: usize = 6;
/// \[DESIGN\] The least the pool shrinks to beside the connections, one
/// part in sixteen of the budget.
const POOL_FLOOR_PART: usize = 16;

/// \[DESIGN\] The default of the server's limit of connections under
/// `limit`, at most `most`, its own default under none.
pub(crate) fn connections_of(limit: Option<usize>, most: usize) -> usize {
    let Some(limit) = limit else { return most };
    let share = budget_of(limit).checked_div(CONNECTIONS_PART).unwrap_or(0);
    share.checked_div(CONNECTION_BYTES).unwrap_or(0).max(LEAST_CONNECTIONS).min(most)
}

/// \[DESIGN\] The pool of `pool` bytes held under `limit` beside the
/// charges of `connections` connections, as the module says. Under no
/// limit it is as given.
pub(crate) fn pool_beside(limit: Option<usize>, budget: usize, pool: usize, connections: usize) -> usize {
    if limit.is_none() {
        return pool;
    }
    let charges = connections.saturating_mul(CONNECTION_BYTES);
    let room = budget.saturating_sub(charges).saturating_sub(budget.checked_div(ROOM_PART).unwrap_or(0));
    pool.min(room.max(budget.checked_div(POOL_FLOOR_PART).unwrap_or(0)))
}

/// \[DESIGN\] The setting of a server's limit of connections, and its
/// default under no limit, whose default the memory limit sets
/// (`Database::follow_connections`).
#[derive(Debug, Clone)]
pub(crate) struct Connected {
    /// The setting's name.
    pub(crate) setting: String,
    /// Its default under no limit, the most a limit's default is.
    pub(crate) most: usize,
}
