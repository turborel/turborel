//! The mutation of a login the database was opened again during (RULES.md
//! R-TEST-9, D1427).

use super::super::{Mutation, Package};

/// The fix of issue 72's login refused as a wrong password, taken back.
pub const LOGINS: [Mutation; 1] = [Mutation {
    name: "login-across-a-reopen-let-through",
    package: Package::Core,
    breaks: "a login begun before its database was opened again in place is checked as if it was not",
    file: "src/db/database/service.rs",
    original: "        if of != self.service() {\n            let msg = \"[DESIGN] RULES.md D1427",
    replacement: "        if of != self.service() && of == u64::MAX {\n            let msg = \"[DESIGN] RULES.md D1427",
    integration: &["following::a_login_the_database_was_opened_again_during_is_rejected_not_refused"],
    unit: &[],
}];
