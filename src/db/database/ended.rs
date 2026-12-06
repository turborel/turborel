//! \[EXTENSION\] A database's transactions ended (RULES.md D334). It counts
//! how many committed and how many rolled back since it was opened, of
//! every session, each as its session's diagnostics area counts it
//! [ISO/IEC 9075-2:2023 §23.1 GR2h, GR2i]. Transactions in doubt, held
//! until the database is dropped (RULES.md D25), are counted as neither. A
//! database opened again in place counts on. A handle to the counts reads
//! them as they grow, as INFORMATION_SCHEMA.SERVER does.

use std::sync::{Arc, PoisonError};

use super::Database;
use crate::sync::Sums;
use crate::txn::Txn;

/// The counts of transactions ended, those committed and then those
/// rolled back. Every transaction's end adds to them, so each thread adds on a
/// stripe of its own and a reader sums them (`sync/summed.rs`), and no
/// end writes a line every session writes (RULES.md D3713). There is a
/// stripe for each processor online, as a table's counts have.
pub(in crate::db) struct Ended(Sums<2>);

impl Default for Ended {
    fn default() -> Ended {
        Ended(Sums::new(crate::txn::counted_stripes()))
    }
}

/// How many transactions a database ended since it was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransactionsEnded {
    /// Those committed.
    pub committed: u64,
    /// Those rolled back.
    pub rolled_back: u64,
}

impl Ended {
    /// The counts now.
    fn read(&self) -> TransactionsEnded {
        let [committed, rolled_back] = self.0.sums();
        TransactionsEnded { committed, rolled_back }
    }
}

/// A database's counts of transactions ended, read as they grow, by a
/// handle that keeps no more of the database alive.
#[derive(Clone)]
pub struct EndedCounts(Arc<Ended>);

impl EndedCounts {
    /// How many transactions the database committed and rolled back since
    /// it was opened, of every session.
    pub fn now(&self) -> TransactionsEnded {
        self.0.read()
    }
}

impl Database {
    /// Counts a transaction ended, committed or not.
    pub(in crate::db) fn count_ended(&self, committed: bool) {
        let added = if committed { [1, 0] } else { [0, 1] };
        // A count past u64 would take longer than any database runs, so it
        // wraps rather than fails.
        self.0.ended.0.add(added);
    }

    /// How many transactions it committed and rolled back since it was
    /// opened, of every session.
    pub fn transactions_ended(&self) -> TransactionsEnded {
        self.0.ended.read()
    }

    /// Its counts of transactions ended, as a handle that reads them.
    pub fn ended_counts(&self) -> EndedCounts {
        EndedCounts(Arc::clone(&self.0.ended))
    }

    /// Holds `tx`, in doubt, until the database is dropped (RULES.md D25).
    pub(in crate::db) fn hold_in_doubt(&self, tx: Arc<Txn>) {
        // Entries are added whole, so a poisoned list is whole.
        self.0.in_doubt.lock().unwrap_or_else(PoisonError::into_inner).push(tx);
    }
}
