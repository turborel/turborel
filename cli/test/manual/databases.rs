//! The examples of OPEN DATABASE and CLOSE DATABASE, run as printed, by
//! the owner of a server's default, ANN, the server's SERVER.DATABASES
//! listing SALES.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::error::Result;
use turborel::value::Value;
use turborel_cli::Dialer;
use turborel_client::agent::Agent;
use turborel_server::auth::Trust;
use turborel_server::databases::{DATABASES, Opened, Opener};
use turborel_test_support::server::start_opening;

use super::Client;
use crate::common::{Scratch, options};

/// Opens each database from its directory, its clients trusted.
struct Dirs;

impl Opener for Dirs {
    fn open(&self, _: &str, directory: &str) -> Result<Opened> {
        let db = Database::new();
        db.open_files(&db.file_system()?, Path::new(directory), &OpenOptions::default())?;
        Ok(Opened { database: db, authenticators: vec![Arc::new(Trust)] })
    }

    fn close(&self, _: &str, db: &Database) -> Result<()> {
        db.close()
    }
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D1551, D1552. The examples of
/// CLOSE DATABASE, then of OPEN DATABASE, run as printed, by the default's
/// owner, ANN, SERVER.DATABASES listing SALES, kept in a directory of its
/// own.
#[test]
fn the_database_statements_run_as_printed() {
    let scratch = Scratch::new("manual-databases");
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    turborel_server::databases::declare(&db).unwrap();
    let listed = format!("SALES={}", scratch.path("sales").display());
    db.set_setting(DATABASES, &Value::Char(listed.into())).unwrap();
    let server = start_opening(&db, Arc::new(Dirs));
    let mut given = options(&server, vec![]);
    "ANN".clone_into(&mut given.user);
    let connection = turborel_cli::connect(&given, || Ok(String::new())).unwrap();
    let agent = Agent::connected(Dialer::new(given, Box::new(|| Ok(String::new()))), connection);
    let mut ann = Client { agent, user: "ANN".to_owned(), server };
    for page in ["sql/statements/close-database.md", "sql/statements/open-database.md"] {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}
