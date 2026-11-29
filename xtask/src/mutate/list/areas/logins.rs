//! The mutations of a login the database was opened again during (RULES.md
//! R-TEST-9, D1427). They are in the core, and in the server's exchange
//! and its ChangeUser.

use super::super::{Mutation, Package};

/// A login during a reopen rejected as a connection, taken away in the
/// core and in the server's wiring of it.
pub const LOGINS: [Mutation; 3] = [
    Mutation {
        name: "login-across-a-reopen-let-through",
        package: Package::Core,
        breaks: "a login begun before its database was opened again in place is checked as if it was not",
        file: "src/db/database/service.rs",
        original: "        if of != self.service() {\n            let msg = \"[DESIGN] RULES.md D1427",
        replacement: "        if of != self.service() && of == u64::MAX {\n            let msg = \"[DESIGN] RULES.md D1427",
        integration: &["following::a_login_the_database_was_opened_again_during_is_rejected_not_refused"],
        unit: &[],
    },
    Mutation {
        name: "exchange-across-a-reopen-refused",
        package: Package::Server,
        breaks: "an exchange refused after its database was opened again in place is refused as a wrong password, and counted",
        file: "server/src/native.rs",
        original: "                db.refuse_reopened_since(opened)?;\n                logins.failed(db, peer);\n",
        replacement: "                logins.failed(db, peer);\n",
        integration: &["reopened::rejected_across_reopens_by_hello", "reopened::rejected_across_reopens_by_change_user"],
        unit: &[],
    },
    Mutation {
        name: "change-user-service-wrong",
        package: Package::Server,
        breaks: "a ChangeUser's login keeps a service other than the one it began in, so every refusal reads as a reopen",
        file: "server/src/native/renew.rs",
        original: "    let opened = db.login_service()?;\n",
        replacement: "    let opened = db.login_service()?.wrapping_add(1);\n",
        integration: &["reopened::rejected_across_reopens_by_change_user"],
        unit: &[],
    },
];
