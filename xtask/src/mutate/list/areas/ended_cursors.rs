//! The mutations of a connection's cursors as their transaction ends
//! (RULES.md R-TEST-9, D3680). The cursors a transaction's end closed
//! leave the table before each request, a Fetch of one fails as closed
//! with its transaction, a Close or an Execute forgets that, and so does
//! a Deallocate of its statement.

use super::super::{Mutation, Package};

/// The test over a connection, frame by frame.
const ENDED: &str = "ended_cursors::a_transaction_end_closes_every_cursor_of_the_connection";

/// Each mechanism taken away, which its test must then fail.
pub const ENDED_CURSORS: [Mutation; 6] = [
    Mutation {
        name: "ended-cursors-kept",
        package: Package::Server,
        breaks: "a cursor its transaction's end closed stays in the table, so an Execute finds it open",
        file: "server/src/native/requests.rs",
        original: "        self.close_ended();\n",
        replacement: "",
        integration: &[ENDED],
        unit: &[],
    },
    Mutation {
        name: "cursor-never-ended",
        package: Package::Server,
        breaks: "no cursor is told closed with its transaction, so each stays in the table",
        file: "src/db/stream.rs",
        original: "    pub fn ended(&self) -> bool {\n        lock_builtin(&self.rows).is_none()\n",
        replacement: "    pub fn ended(&self) -> bool {\n        false\n",
        integration: &[ENDED],
        unit: &[],
    },
    Mutation {
        name: "ended-fetch-not-open",
        package: Package::Server,
        breaks: "a Fetch of a cursor closed with its transaction fails as one never opened",
        file: "server/src/native/requests/transaction_ends.rs",
        original: "        if self.ended.contains(&at) {",
        replacement: "        if false {",
        integration: &[ENDED],
        unit: &[],
    },
    Mutation {
        name: "ended-close-remembered",
        package: Package::Server,
        breaks: "a cursor closed after its transaction's end is still told closed with its transaction",
        file: "server/src/native/requests/transaction_ends.rs",
        original: "        self.ended.remove(&at);\n        self.cursors.remove(&at).ok_or_else(not_open)\n",
        replacement: "        self.cursors.remove(&at).ok_or_else(not_open)\n",
        integration: &[ENDED],
        unit: &[],
    },
    Mutation {
        name: "ended-execute-remembered",
        package: Package::Server,
        breaks: "a cursor opened anew is still told closed with its transaction, so its Fetch fails",
        file: "server/src/native/requests.rs",
        original: "        self.ended.remove(&at);\n",
        replacement: "",
        integration: &[ENDED],
        unit: &[],
    },
    Mutation {
        name: "ended-deallocate-remembered",
        package: Package::Server,
        breaks: "a statement prepared again finds its cursor told closed with a transaction",
        file: "server/src/native/requests.rs",
        original: "        self.ended.retain(|(statement, _)| *statement != n);\n",
        replacement: "",
        integration: &[ENDED],
        unit: &[],
    },
];
