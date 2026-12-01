//! How a transaction ends with its session, waits for locks, and the
//! modes of the locks it takes (RULES.md D28).

/// What happens to an open transaction when its session ends. The choice is
/// implementor-defined [X3.135-1986 §7.1 GR2].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// Commit the open transaction.
    Commit,
    /// Roll the open transaction back.
    Rollback,
}

/// Whether a transaction that finds a table locked against it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LockWait {
    /// The statement is refused at once (SQLCODE -911). Safe for a program
    /// that drives several sessions from one thread, where a wait could
    /// never end.
    #[default]
    NoWait,
    /// The statement waits until the holder ends its transaction. A wait
    /// that would deadlock is refused at once (SQLCODE -911). This is for
    /// sessions on threads of their own, as a server runs them.
    Wait,
}

/// The coordinator's table locks, weakest first. A held lock is only ever
/// strengthened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LockMode {
    /// Held by readers of a table whose engine leaves isolation to the
    /// coordinator, and by writers of a table whose engine isolates
    /// transactions itself. Any number of transactions may hold it together.
    Shared,
    /// \[DESIGN\] Held by a read that intends to write what it reads. A
    /// searched UPDATE or DELETE takes it on its table, and so does an
    /// updatable cursor. One transaction may hold it, beside any number
    /// holding shared locks. So two such reads of a table take turns
    /// instead of deadlocking when each goes on to write.
    Update,
    /// Held by one writer, alone.
    Exclusive,
}
