//! The mutations of several databases served by one server (RULES.md
//! R-TEST-9, D1550 to D1552). They take away the database a Hello names,
//! the ending of a closed database's connections, and the owner's check
//! of OPEN and CLOSE DATABASE.

use super::super::{Mutation, Package};

/// Each mechanism of the databases a server serves broken alone, and the
/// tests that fail.
pub const SERVED_DATABASES: [Mutation; 3] = [
    Mutation {
        name: "hello-database-ignored",
        package: Package::Server,
        breaks: "a Hello naming a database is served by the default",
        file: "server/src/databases/entered.rs",
        original: "let Some(written) = database else {",
        replacement: "let Some(written) = database.filter(|_| false) else {",
        integration: &["databases::a_hello_names_the_database_its_connection_is_of", "databases::users_and_credentials_do_not_cross"],
        unit: &[],
    },
    Mutation {
        name: "closed-database-connections-kept",
        package: Package::Server,
        breaks: "a database closed keeps its connections, served by a database being closed",
        file: "server/src/databases.rs",
        original: "        served.shut();\n",
        replacement: "",
        integration: &["databases::opened::listed_databases_open_and_close_on_their_own"],
        unit: &[],
    },
    Mutation {
        name: "open-database-by-anyone",
        package: Package::Core,
        breaks: "OPEN DATABASE and CLOSE DATABASE run by a user who is not the owner",
        file: "src/db/served/databases.rs",
        original: "        self.served_by_owner(what)?;\n",
        replacement: "",
        integration: &["embedded_databases::open_and_close_database_reach_the_server"],
        unit: &[],
    },
];
