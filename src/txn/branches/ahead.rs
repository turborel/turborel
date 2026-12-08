//! \[EXTENSION\] (RULES.md D4297) Whether the anchor's branch of a
//! transaction over ranges, told its global timestamp, may wait for the
//! branches before it in the global order, or its transaction rolls back.
//!
//! An anchor's commit record is its transaction's decision (RULES.md
//! D3777), so an anchor that waits holds its decision back. Two anchors
//! could then each wait for the other's undecided branch on its own range,
//! a deadlock over two ranges that no range sees whole. Before the anchor
//! writes its decision it may still roll back, as presumed abort reads a
//! transaction with no commit record. So it waits as a lock request does
//! under wait-die (Rosenkrantz, Stearns and Lewis, "System Level
//! Concurrency Control for Distributed Database Systems", ACM TODS 3(2),
//! 1978). It waits for an undecided branch only if its own transaction is
//! the older, and else its transaction rolls back. Every branch a branch
//! decided ahead of it waits for is ahead of it too, so a wait through one
//! is judged the same. Each wait of a decision is then for a younger
//! transaction, and no cycle closes. Under NOWAIT, which a program running
//! several sessions on one thread sets, it waits for nothing, as no other
//! thread would end what it waits for.

use std::collections::BTreeMap;

use super::Branch;
use crate::error::{Code, SqlError, SqlState};
use crate::txn::{LockWait, Timestamp};

/// The branches before the branch `name`, told `global`, in the global
/// order among `kept`, each name and whether it is decided.
pub(super) fn ahead<'a>(kept: &'a BTreeMap<Vec<u8>, Branch>, name: &[u8], global: Timestamp) -> Vec<(&'a [u8], bool)> {
    kept.iter()
        .filter(|(other, b)| other.as_slice() != name && b.time < global && b.global.is_none_or(|g| (g, other.as_slice()) < (global, name)))
        .map(|(other, b)| (other.as_slice(), b.global.is_some()))
        .collect()
}

/// The age of the transaction `name`, its anchor's clock reading and
/// then its name, the older first (RULES.md D3773).
fn age(name: &[u8]) -> (u64, &[u8]) {
    let reading = name.get(8..16).and_then(|b| <[u8; 8]>::try_from(b).ok()).map_or(0, u64::from_be_bytes);
    (reading, name)
}

/// Why the anchor's branch `name`, waiting as `wait` says, may not wait
/// for `ahead`, if it may not.
pub(super) fn refused(wait: LockWait, name: &[u8], ahead: &[(&[u8], bool)]) -> Option<SqlError> {
    let why = if wait == LockWait::NoWait {
        "a transaction over ranges whose commit would wait for one before it in the global order, with LOCKS.WAIT NOWAIT"
    } else if ahead.iter().any(|(other, decided)| !decided && age(other) < age(name)) {
        "a transaction over ranges whose commit would wait for an older one not yet decided"
    } else {
        return None;
    };
    Some(
        SqlError::new(Code::Conflict, format!("[EXTENSION] RULES.md D4297: {why}, so it was rolled back"))
            .with_state(SqlState::SERIALIZATION_FAILURE),
    )
}
