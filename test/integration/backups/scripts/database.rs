//! The round trip of SCRIPT DATABASE of what is the database's own and of
//! no schema (RULES.md D4164, D4165, D4178). Its settings, its users with
//! their limits and what ALTER USER gives them, its roles and their
//! grants, and the remarks on them are made again by the script. No
//! password is written, so a user that signed in by one signs in by a
//! certificate alone until it is given one again.

use turborel::db::{Credentials, Database};
use turborel::error::Result;

use super::{OWNER, owned, remade, same, script, script_rows};
use crate::common::rows;

/// A credentials plug-in whose verifier is the user's name, a colon and
/// the password. It is plain to read, so a test sees what was kept. A
/// test-local plug-in (RULES.md D6); no real one is so weak.
struct Plain;

impl Credentials for Plain {
    fn name(&self) -> &'static str {
        "plain"
    }
    fn verifier(&self, user: &str, password: &str) -> Result<Vec<u8>> {
        Ok(format!("{user}:{password}").into_bytes())
    }
}

/// Runs each of `statements` as `who` in `db`, each committed alone, as
/// CREATE USER and ALTER USER run with no transaction open.
pub fn run(db: &Database, who: &str, statements: &[&str]) {
    let s = db.session(who);
    for sql in statements {
        s.direct(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        s.direct("COMMIT").unwrap();
    }
}

/// Users of every kind, roles made by the owner and by a user, grants of
/// roles by the owner and by a grantee, settings and remarks.
pub fn people(db: &Database) {
    run(
        db,
        OWNER,
        &[
            "SET DATABASE DIAGNOSTICS.LEVEL = 'WARNING'",
            "SET DATABASE CATALOG.NAME = 'SHOP'",
            "CREATE USER ANN WITH CERTIFICATE CONNECTION LIMIT 5 WORKER LIMIT 2",
            "CREATE USER BOB WITH CERTIFICATE",
            "CREATE USER CAROL WITH CERTIFICATE",
            "ALTER USER BOB CREATE ROLE",
            "ALTER USER ANN SET STATEMENT LOG ON",
            "ALTER USER ANN PROTECTED",
            "ALTER USER BOB REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2026-01-02 03:04:05.123456+00:00'",
            "ALTER USER OWNER STATEMENT LIMIT 9",
            "CREATE ROLE CLERK",
            "GRANT CLERK TO ANN WITH ADMIN OPTION",
            "ALTER USER ANN DEFAULT ROLE CLERK",
            "GRANT BACKUP TO CAROL",
            "COMMENT ON USER ANN IS 'the clerk'",
            "COMMENT ON ROLE CLERK IS 'clerks'",
            "COMMENT ON DATABASE SHOP IS 'the shop'",
        ],
    );
    run(db, "BOB", &["CREATE ROLE AUDIT", "COMMENT ON ROLE AUDIT IS 'audits'", "GRANT AUDIT TO ANN"]);
    run(db, "ANN", &["GRANT CLERK TO BOB"]);
    run(db, OWNER, &["ALTER USER BOB NO CREATE ROLE"]);
}

/// Verifies: [EXTENSION] RULES.md D4164, D4165, D4178. The script of a
/// database made again holds its settings, its users with their limits,
/// statement log, protection, certificate cutoff and default role, the
/// owner's limits, its roles made by the owner and by a user that may make
/// roles no more, the grants of roles by the owner and by a grantee WITH
/// ADMIN OPTION, and the remarks on a user, a role and the database, as
/// the owner and each user see them. No password is written, so a user
/// that signed in by password signs in by a certificate alone, and holds
/// all it held again once the owner gives it a password.
#[test]
fn users_roles_and_settings_are_made_again() {
    let db = owned();
    db.set_credentials(Box::new(Plain)).unwrap();
    people(&db);
    run(&db, OWNER, &["CREATE USER DAN WITH PASSWORD 'pw'"]);
    let statements = script(&db.session(OWNER), "");
    assert!(statements.iter().any(|s| s == "CREATE USER DAN WITH CERTIFICATE"), "{statements:?}");
    assert!(!statements.iter().any(|s| s.contains("pw") || s.contains("PASSWORD")), "{statements:?}");
    let copy = remade(&db, "");
    let sign_in = "SELECT SIGN_IN FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'DAN'";
    let owner = copy.session(OWNER);
    assert_eq!(rows(&owner, sign_in).unwrap(), ["CERTIFICATE"]);
    owner.direct("COMMIT").unwrap();
    copy.set_credentials(Box::new(Plain)).unwrap();
    run(&copy, OWNER, &["ALTER USER DAN SIGN IN BY PASSWORD 'pw'"]);
    same(&db, &copy, &[OWNER, "ANN", "BOB", "CAROL", "DAN"]);
}

/// Verifies: [EXTENSION] RULES.md D4164. A script of the schemas named
/// writes nothing of the database's own, no setting, user, role, grant
/// of a role or remark on one of them.
#[test]
fn a_script_of_schemas_writes_nothing_of_the_database() {
    let db = owned();
    people(&db);
    run(&db, OWNER, &["CREATE SCHEMA S"]);
    let kinds: Vec<String> = script_rows(&db.session(OWNER), "SCHEMA S").into_iter().map(|row| row[1].clone()).collect();
    for own in ["SETTING", "USER", "ROLE", "ROLE GRANT", "COMMENT", "EXTENSION"] {
        assert!(!kinds.iter().any(|k| k == own), "{own} in {kinds:?}");
    }
}
