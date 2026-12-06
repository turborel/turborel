//! The round trip of SCRIPT DATABASE of the graphs, embedding models and
//! vector pipelines (RULES.md D4177). A database's tables and rows are
//! made alike in a new one, then the statements of the script's graphs,
//! models, pipelines and indexes run there. The two hold the same.

use turborel::db::Database;

use super::indexes::{of_kinds, run};
use super::{OWNER, owned, replay, same};

/// The kinds of the statements of this family and of the indexes.
const KINDS: [&str; 7] = ["GRAPH TYPE", "GRAPH", "PROPERTY GRAPH", "SEQUENCE", "EMBEDDING MODEL", "VECTOR PIPELINE", "INDEX"];

/// The schema OWNER, a table of people, one of who knows whom, of
/// documents and of their chunks, with their rows.
fn tables(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION OWNER").unwrap();
    run(
        db,
        &[
            "CREATE TABLE OWNER.P (ID INTEGER NOT NULL PRIMARY KEY, NAME VARCHAR(20))",
            "CREATE TABLE OWNER.K (ID INTEGER NOT NULL PRIMARY KEY, A INTEGER NOT NULL REFERENCES OWNER.P, \
             B INTEGER NOT NULL REFERENCES OWNER.P, W INTEGER)",
            "INSERT INTO OWNER.P VALUES (1, 'ann'), (2, 'bob'), (3, 'cy')",
            "INSERT INTO OWNER.K VALUES (10, 1, 2, 5), (11, 2, 3, 6), (12, 3, 1, 7)",
            "CREATE TABLE OWNER.DOCS (ID INTEGER NOT NULL PRIMARY KEY, BODY VARCHAR(200))",
            "CREATE TABLE OWNER.CHUNKS (DOC INTEGER, N INTEGER, T VARCHAR(400), E VECTOR(4, FLOAT32))",
            "INSERT INTO OWNER.DOCS VALUES (1, 'one two three four five'), (2, 'six seven')",
        ],
    );
}

/// Verifies: [EXTENSION] RULES.md D4177. An ENFORCED property graph of
/// labels and properties, its adjacency, label and reachability indexes,
/// a TRUSTED one of undirected edges and a label of no properties, a
/// graph type, a typed and an open GQL graph, an embedding model, a
/// vector pipeline and a hybrid index that embeds its text are written
/// as the statements that make them again, and what a graph, a pipeline
/// or a hybrid index makes beside it is left to it. The database made of
/// them holds the same.
#[test]
fn graphs_models_and_pipelines_are_made_again() {
    let db = owned();
    tables(&db);
    run(
        &db,
        &[
            "CREATE PROPERTY GRAPH OWNER.NET VERTEX TABLES (OWNER.P KEY (ID) LABEL PERSON PROPERTIES (NAME)) \
             EDGE TABLES (OWNER.K KEY (ID) SOURCE KEY (A) REFERENCES P (ID) DESTINATION KEY (B) REFERENCES P (ID) \
             LABEL KNOWS PROPERTIES (W, W * 2 AS DOUBLE_W)) OPTIONS (ENFORCED MODE)",
            "CREATE LABEL INDEX ON GRAPH OWNER.NET",
            "CREATE REACHABILITY INDEX ON GRAPH OWNER.NET EDGE TABLE K",
            "CREATE PROPERTY GRAPH OWNER.LOOSE VERTEX TABLES (OWNER.P AS PEOPLE KEY (ID) LABEL HUMAN NO PROPERTIES) \
             EDGE TABLES (OWNER.K AS LINK KEY (ID) UNDIRECTED SOURCE KEY (A) REFERENCES PEOPLE (ID) \
             DESTINATION KEY (B) REFERENCES PEOPLE (ID) DEFAULT LABEL) OPTIONS (TRUSTED MODE)",
            "CREATE GRAPH TYPE OWNER.GT { NODE CITY {NAME STRING} }",
            "CREATE GRAPH OWNER.ROADS TYPED OWNER.GT",
            "CREATE GRAPH OWNER.FREE ANY",
            "CREATE EMBEDDING MODEL OWNER.M WITH (TYPE = 'HASH_DENSE', DIMENSIONS = 4, VERSION = 2, NGRAMS = 2)",
            "CREATE VECTOR PIPELINE OWNER.PIPE SOURCE OWNER.DOCS (ID, BODY) CHUNK BY WORDS MAX 2 \
             EMBED USING OWNER.M TARGET OWNER.CHUNKS (DOC, N, T, E)",
            "CREATE HYBRID VECTOR INDEX DOCS_H ON OWNER.DOCS (BODY) PARAMETERS (MODEL M)",
        ],
    );
    let statements = of_kinds(&db, &KINDS);
    for kept in ["DOCS_H_VECTORS", "DOCS_H_PIPELINE", "ROADS$CITY"] {
        assert!(!statements.iter().any(|s| s.contains(kept)), "{kept} is left to what made it: {statements:#?}");
    }
    let copy = owned();
    tables(&copy);
    replay(&copy, &statements);
    same(&db, &copy, &[OWNER]);
}
