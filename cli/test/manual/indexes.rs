//! The examples of CREATE INDEX, ALTER INDEX and DROP INDEX, run as
//! printed.

use turborel::db::Database;

use super::{Client, Example, examples, spatial_database};

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D92. The examples of
/// CREATE INDEX of key parts that are expressions run as printed, as ANN.
/// They are those of table PARCELS, made, read through its indexes and
/// refused.
#[test]
fn the_expression_index_examples_run_as_printed() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let mut ann = Client::of(&db, "ANN");
    let page = "sql/statements/create-index.md";
    let parcels: Vec<Example> =
        examples(page).into_iter().filter(|e| matches!(e, Example::Sql { sql, .. } if sql.contains("PARCELS"))).collect();
    assert_eq!(ann.run(page, &parcels, None), 2, "it shows its examples' output");
}

/// Verifies: [DESIGN] RULES.md R-DOC-8, D85. The examples of CREATE INDEX
/// run as printed, as ANN, of its table STAFF and a view V of it, with
/// GEOMETRY registered for its R-tree of locations. Those of ALTER INDEX
/// and DROP INDEX, of its indexes, follow in the same session, once its
/// transaction is committed.
#[test]
fn the_create_index_examples_run_as_printed() {
    let db = spatial_database();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION ANN \
         CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(30), DEPT CHAR(3)) \
         CREATE VIEW V AS SELECT ID FROM STAFF",
    )
    .unwrap();
    let mut ann = Client::of(&db, "ANN");
    assert!(ann.page("sql/statements/create-index.md") > 0, "it shows its examples' output");
    // Its last example leaves a transaction active, which an index
    // statement is refused in.
    ann.set_up("COMMIT");
    for page in ["sql/statements/alter-index.md", "sql/statements/drop-index.md"] {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}
