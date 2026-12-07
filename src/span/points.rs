//! \[EXTENSION\] (RULES.md D4230) The points a transaction over ranges
//! passes as its coordinator commits it (`txn/spanned/commit.rs`), told to
//! the node's `Ranger` as each is reached. A server does nothing at them.
//! A simulator of the cluster stops the coordinator at one, as a crash
//! there would, and checks that every branch learns one decision after
//! (Gray and Lamport, "Consensus on Transaction Commit", ACM TODS 31(1),
//! 2006, whose two-phase commit blocks only while its coordinator is lost
//! between those points).

/// \[EXTENSION\] A point of a coordinator's commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Point {
    /// About to send PREPARE to a branch, after as many before it
    /// answered PREPARED.
    Preparing(usize),
    /// The anchor's own branch prepared, its prepare record synced, and
    /// its commit record not yet written.
    Prepared,
    /// The anchor's commit record, the decision, written.
    Decided,
    /// About to send COMMIT to a branch, after as many before it were
    /// sent theirs.
    Committing(usize),
}
