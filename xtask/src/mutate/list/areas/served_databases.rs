//! The mutations of several databases served by one server (RULES.md
//! R-TEST-9, D1550 to D1552, D1615). They take away the database a Hello names,
//! each database's own budget, credentials, log lines and connections
//! shown, the following of SERVER.DATABASES, the ending of a closed
//! database's connections and the wait for them, the failing of one whose
//! node stopped, and the owner's check of OPEN and CLOSE DATABASE. One
//! begins a replica's work as it opens, before the server serves it
//! (D1615).

use super::super::{Mutation, Package};

/// Each mechanism of the databases a server serves broken alone, and the
/// tests that fail.
pub const SERVED_DATABASES: [Mutation; 11] = [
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
    Mutation {
        name: "served-database-is-the-default",
        package: Package::Server,
        breaks: "a database served by its name runs on the default, its budget the default's",
        file: "server/src/databases.rs",
        original: "        let served = Served::named(&name, opened)?;\n",
        replacement: "        let served = Served::named(&name, Opened { database: self.0.home.clone(), ..opened })?;\n",
        integration: &["databases::a_budget_exhausted_in_one_database_leaves_the_others_running"],
        unit: &[],
    },
    Mutation {
        name: "credentials-of-the-default",
        package: Package::Server,
        breaks: "a Hello naming a database is proved by the default's authenticators, over the default's users",
        file: "server/src/native.rs",
        original: "&entered.services, (hello, offer)).await?;",
        replacement: "services, (hello, offer)).await?;",
        integration: &["databases::users_and_credentials_do_not_cross"],
        unit: &[],
    },
    Mutation {
        name: "served-lines-unnamed",
        package: Package::Turboreld,
        breaks: "a served database's log lines do not name it",
        file: "turboreld/src/served.rs",
        original: "        Ok(lines.naming(name))",
        replacement: "        Ok(lines)",
        integration: &["databases::the_program_serves_the_databases_it_lists"],
        unit: &[],
    },
    Mutation {
        name: "databases-unfollowed",
        package: Package::Server,
        breaks: "a change of SERVER.DATABASES opens and closes nothing",
        file: "server/src/databases.rs",
        original: "                databases.reconciled(now).await;\n",
        replacement: "",
        integration: &["databases::opened::listed_databases_open_and_close_on_their_own"],
        unit: &[],
    },
    Mutation {
        name: "connection-shown-by-the-default",
        package: Package::Server,
        breaks: "a connection of a named database stays shown by the default, so another database's debugger finds it",
        file: "server/src/databases/entered.rs",
        original: "let (moved, listed) = present.moved(&services.served().shown);",
        replacement: "let (moved, listed) = present.moved(&home.served().shown);",
        integration: &["databases::a_debugger_attaches_within_its_own_database"],
        unit: &[],
    },
    Mutation {
        name: "close-waits-for-none",
        package: Package::Server,
        breaks: "a database closed is closed before its connections have ended",
        file: "server/src/databases/served.rs",
        original: "            if self.shown.connections() == 0 {",
        replacement: "            if true {",
        integration: &[
            "databases::opened::listed_databases_open_and_close_on_their_own",
            "databases::opened::opening_and_closing_under_load_leaves_the_others_running",
        ],
        unit: &[],
    },
    Mutation {
        name: "node-stop-unwatched",
        package: Package::Server,
        breaks: "a database whose node a host plug-in's failure stopped is served on",
        file: "server/src/databases.rs",
        original: "        self.halting(&name, &served.db);\n",
        replacement: "",
        integration: &["databases::a_database_whose_node_stops_fails_alone"],
        unit: &[],
    },
    Mutation {
        name: "replica-work-begun-as-opened",
        package: Package::Turboreld,
        breaks: "a replica's owner and file settings begin as it opens, taking the definitions' turn before the server serves it",
        file: "turboreld/src/served.rs",
        original: "insert(name.to_owned(), late);",
        replacement: "insert(name.to_owned(), late);\n                self.served(name, &db);",
        integration: &[],
        unit: &["served::tests::a_replica_served_begins_its_work_once_the_server_serves_it"],
    },
];
