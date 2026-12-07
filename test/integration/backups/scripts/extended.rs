//! The round trip of SCRIPT DATABASE of the privileges, the spatial
//! definitions and the remarks (RULES.md D4165, D4180). The objects they
//! are on are made alike in both databases, and the statements of the
//! script of these kinds, run in the copy, give it the same grants,
//! registrations and remarks.

use turborel::db::Database;

use super::database::{people, run};
use super::{OWNER, owned, replay, same, script_rows};
use crate::common::rows;

/// The kinds of the script's statements this family and the database's
/// write, and those that change whom the script acts as.
const KINDS: [&str; 12] = [
    "SETTING",
    "EXTENSION",
    "USER",
    "ROLE",
    "ROLE GRANT",
    "SPATIAL REFERENCE SYSTEM",
    "LINEAR REFERENCING METHOD",
    "COLUMN REGISTRATION",
    "GRANT",
    "COMMENT",
    "AUTHORIZATION",
    "COMMIT",
];

/// A grid's definition, of a spatial reference system.
const GRID: &str = "GEOGCS[\"grid\",DATUM[\"d\",SPHEROID[\"s\",1,0]],PRIMEM[\"p\",0],UNIT[\"u\",1]]";

/// The objects of schema S the grants and remarks are on, made by the
/// owner.
fn objects(db: &Database) {
    run(
        db,
        OWNER,
        &[
            "CREATE SCHEMA S",
            "CREATE TABLE S.T (K INTEGER PRIMARY KEY, V VARCHAR(10), G ST_GEOMETRY, R ST_LRCURVE)",
            "CREATE VIEW S.W AS SELECT K, V FROM S.T",
            "CREATE DOMAIN S.D AS INTEGER",
            "CREATE SEQUENCE S.Q",
            "CREATE TYPE S.MONEY AS DECIMAL(9, 2) FINAL",
            "CREATE FUNCTION S.F (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X + 1",
        ],
    );
}

/// Verifies: [EXTENSION] RULES.md D4165, D4180. The grants of privileges
/// on a table and its columns, a view, a domain, a sequence generator, a
/// distinct type and a function, EXECUTE and DEBUG among them, to users,
/// a role and PUBLIC, WITH GRANT OPTION, by the owner and by a grantee,
/// and on the future tables of a schema and of every schema, the spatial
/// reference systems and linear referencing method defined, with and
/// without an organization, the columns registered with them, and the
/// remarks on objects of a schema, are made again by the script, as the
/// owner and each user see them, and as the views of privileges and of
/// spatial definitions show them.
#[test]
fn grants_spatial_definitions_and_remarks_are_made_again() {
    let db = owned();
    objects(&db);
    people(&db);
    let srs = format!("CALL ST_DEFINESRS('LOCAL GRID', 900001, 'ACME', 7, '{GRID}', 'a site grid')");
    let bare =
        format!("CALL ST_DEFINESRS('BARE', 900002, CAST(NULL AS VARCHAR(1)), CAST(NULL AS INTEGER), '{GRID}', CAST(NULL AS VARCHAR(1)))");
    run(
        &db,
        OWNER,
        &[
            &srs,
            &bare,
            "CALL ST_DEFINELRM('KM', 1, 'ACME', 7, 'LRMID 1, LRMNAME \"km\", LRMTYPE \"absolute\", LRMUOM \"metre\"', 'posts')",
            "CALL ST_REGISTERGEOMETRYCOLUMN('S', 'T', 'G', 'LOCAL GRID')",
            "CALL ST_REGISTERLRCOLUMN('S', 'T', 'R', 1)",
            "GRANT SELECT, INSERT (V), UPDATE (V) ON S.T TO ANN WITH GRANT OPTION",
            "GRANT DELETE, REFERENCES (K) ON S.T TO ANN",
            "GRANT SELECT ON S.W TO CLERK",
            "GRANT USAGE ON DOMAIN S.D TO ANN",
            "GRANT USAGE ON SEQUENCE S.Q TO BOB WITH GRANT OPTION",
            "GRANT USAGE ON TYPE S.MONEY TO PUBLIC",
            "GRANT EXECUTE ON FUNCTION S.F (INTEGER) TO ANN",
            "GRANT DEBUG ON FUNCTION S.F (INTEGER) TO BOB",
            "GRANT SELECT ON FUTURE TABLES IN SCHEMA S TO BOB WITH GRANT OPTION",
            "GRANT INSERT ON FUTURE TABLES IN ALL SCHEMAS TO ANN",
            "COMMENT ON SCHEMA S IS 'the shop'",
            "COMMENT ON TABLE S.T IS 'things'",
            "COMMENT ON COLUMN S.T.V IS 'a value'",
            "COMMENT ON TABLE S.W IS 'a view'",
            "COMMENT ON DOMAIN S.D IS 'a domain'",
            "COMMENT ON SEQUENCE S.Q IS 'a sequence'",
            "COMMENT ON TYPE S.MONEY IS 'money'",
            "COMMENT ON FUNCTION S.F (INTEGER) IS 'the next'",
        ],
    );
    run(&db, "ANN", &["GRANT SELECT, UPDATE (V) ON S.T TO BOB"]);
    run(&db, "BOB", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA S TO CLERK", "GRANT USAGE ON SEQUENCE S.Q TO CAROL"]);
    let script = script_rows(&db.session(OWNER), "");
    let statements: Vec<String> = script.into_iter().filter(|row| KINDS.contains(&row[1].as_str())).map(|mut row| row.remove(4)).collect();
    let copy = owned();
    objects(&copy);
    replay(&copy, &statements);
    same(&db, &copy, &[OWNER, "ANN", "BOB", "CAROL"]);
    for defined in [
        "TABLE_PRIVILEGES",
        "COLUMN_PRIVILEGES",
        "USAGE_PRIVILEGES",
        "ROUTINE_PRIVILEGES",
        "FUTURE_PRIVILEGES",
        "ST_INFORMTN_SCHEMA.ST_SPATIAL_REFERENCE_SYSTEMS",
        "ST_INFORMTN_SCHEMA.ST_LRMS",
    ] {
        let read =
            if defined.contains('.') { format!("SELECT * FROM {defined}") } else { format!("SELECT * FROM INFORMATION_SCHEMA.{defined}") };
        for user in [OWNER, "ANN", "BOB"] {
            let (mut was, mut is) = (rows(&db.session(user), &read).unwrap(), rows(&copy.session(user), &read).unwrap());
            was.sort();
            is.sort();
            assert_eq!(was, is, "{defined} as {user} sees it");
        }
    }
}
