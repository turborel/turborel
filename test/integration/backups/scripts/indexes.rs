//! The round trip of SCRIPT DATABASE of the indexes (RULES.md D4176). A
//! database of a table of every index method in memory has its tables
//! and rows made alike in a new one, then the statements of the script's
//! indexes run there. The two hold the same, each index's entries too.

use turborel::db::Database;

use super::{OWNER, owned, replay, same, script_rows};

/// The kinds of the statements of the script that set up whom and where
/// the next runs, which a family's statements need beside them.
const SETUP: [&str; 3] = ["COMMIT", "AUTHORIZATION", "SCHEMA"];

/// The statements of the script of `db` of the kinds `kinds`, with those
/// that set up whom and where they run, in order.
pub fn of_kinds(db: &Database, kinds: &[&str]) -> Vec<String> {
    let rows = script_rows(&db.session(OWNER), "");
    let kept = rows.into_iter().filter(|row| row.get(1).is_some_and(|k| kinds.contains(&k.as_str()) || SETUP.contains(&k.as_str())));
    // The schemas are made by the tables' setup, as the family's needs.
    kept.filter_map(|mut row| row.pop()).filter(|sql| !sql.starts_with("CREATE SCHEMA")).collect()
}

/// Runs `statements` as OWNER of `db`, then commits.
pub fn run(db: &Database, statements: &[&str]) {
    let s = db.session(OWNER);
    for sql in statements {
        s.run(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        s.commit().unwrap();
    }
}

/// The schema OWNER and a table of a column of each kind an index method
/// keys, of three rows.
fn tables(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION OWNER").unwrap();
    run(
        db,
        &["CREATE TABLE OWNER.T (ID INTEGER NOT NULL PRIMARY KEY, NAME VARCHAR(20), BODY VARCHAR(200), DOC VARCHAR(200), \
             X XML, V VECTOR(4, FLOAT32), SV VECTOR(100, 257), G GEOMETRY(4326))"],
    );
    for id in 1..=3 {
        let insert = format!(
            "INSERT INTO OWNER.T VALUES ({id}, 'name {id}', 'the body of row {id}', '{{\"k\":{id}}}', \
             XMLPARSE(DOCUMENT '<a><b>{id}</b></a>' STRIP WHITESPACE), TO_VECTOR('[{id},0,1,2]', 4, 'FLOAT32'), \
             TO_VECTOR('[100,[{id}],[0.5]]', 100, 'FLOAT32', 'SPARSE'), ST_POINT({id}, {id}, 4326))"
        );
        run(db, &[&insert]);
    }
}

/// Verifies: [EXTENSION] RULES.md D4176. An index of each method in
/// memory, B-tree with an expression, hash, full-text, JSON, XML path and
/// value, HNSW, IVF, DiskANN, sparse, R-tree and hybrid, each with the
/// options it sets, is written as the CREATE INDEX that makes it again
/// after the rows and a COMMIT, and the primary key's index is left to
/// its constraint. The database made of it holds the same indexes, each of
/// the same entries.
#[test]
fn every_index_method_is_made_again() {
    let db = owned();
    tables(&db);
    run(
        &db,
        &[
            "CREATE INDEX T_UP ON OWNER.T ((UPPER(NAME)), ID)",
            "CREATE INDEX T_HASH ON OWNER.T (NAME) USING hash",
            "CREATE INDEX T_TEXT ON OWNER.T (BODY) USING fulltext WITH (FULLTEXT.K1 = 1.5, FULLTEXT.B = 0.5)",
            "CREATE INDEX T_DOC ON OWNER.T (DOC) USING json",
            "CREATE INDEX T_PATH ON OWNER.T (X) USING XML_PATH",
            "CREATE INDEX T_VALUE ON OWNER.T (X) USING XML_VALUE",
            "CREATE INDEX T_HNSW ON OWNER.T (V) USING hnsw",
            "CREATE INDEX T_IVF ON OWNER.T (V) USING ivf WITH (IVF.METRIC = EUCLIDEAN, IVF.PROBES = 4)",
            "CREATE INDEX T_ANN ON OWNER.T (V) USING DISKANN WITH (DISKANN.METRIC = MANHATTAN)",
            "CREATE INDEX T_SPARSE ON OWNER.T (SV) USING SPARSE",
            "CREATE INDEX T_G ON OWNER.T (G) USING rtree",
            "CREATE HYBRID VECTOR INDEX T_HYBRID ON OWNER.T (BODY, V)",
        ],
    );
    let statements = of_kinds(&db, &["INDEX"]);
    let written = statements.iter().filter(|s| s.starts_with("CREATE INDEX")).count();
    assert_eq!(written, 12, "every index but the primary key's: {statements:#?}");
    // Each runs outside a transaction, so the script ends the one open
    // before it, a default schema set between them aside.
    let script = script_rows(&db.session(OWNER), "");
    for (at, row) in script.iter().enumerate().filter(|(_, row)| row[1] == "INDEX") {
        let before = script[..at].iter().rev().find(|r| r[1] != "SCHEMA").map(|r| r[4].as_str());
        assert_eq!(before, Some("COMMIT"), "a COMMIT before {}", row[4]);
    }
    let copy = owned();
    tables(&copy);
    replay(&copy, &statements);
    same(&db, &copy, &[OWNER]);
}
