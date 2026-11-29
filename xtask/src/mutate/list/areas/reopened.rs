//! The mutations of a session's end (RULES.md R-TEST-9, D1415): a
//! session's end rolls back a transaction an unrecoverable error failed a
//! statement of.

use super::super::{Mutation, Package};

/// Each fix of issue 72's defects, taken back, which its test must then fail.
pub const REOPENED: [Mutation; 1] = [
    Mutation {
        name: "session-end-commits-a-failed-transaction",
        package: Package::Core,
        breaks: "a session's end commits a transaction a conflict failed a statement of, as SESSION.COMMIT_AT_END says",
        file: "src/db/rollback.rs",
        original: "        if self.current_transaction().is_some_and(|tx| tx.failed_unrecoverably()) {",
        replacement: "        if false && self.current_transaction().is_some_and(|tx| tx.failed_unrecoverably()) {",
        integration: &["session_end::a_transaction_a_conflict_failed_is_rolled_back_as_its_session_ends_20_1"],
        unit: &[],
    },
];
