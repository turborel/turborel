//! A column store table whose first freeze found its rows waiting for the
//! horizon stays noted for maintenance, and is frozen once the horizon
//! moves past them, with no restart and no wait (RULES.md D1460).

use turborel::db::{Database, Session};
use turborel::threads::JobPolicy;

use crate::common::rows;

/// The rows loaded: two whole groups of T.
const ROWS: usize = 8192;

/// The count of T's columns' rows kept in its tree, as COLUMN_STORAGE
/// shows them.
const IN_TREE: &str = "SELECT COALESCE(SUM(ROW_COUNT), 0) FROM INFORMATION_SCHEMA.COLUMN_STORAGE \
                       WHERE TABLE_NAME = 'T' AND ENCODING = 'ROW'";

/// The rows of T's columns `s` finds in its tree, its transaction ended.
fn in_tree(s: &Session) -> String {
    let found = rows(s, IN_TREE).unwrap().concat();
    s.commit().unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D31, D1460: rows loaded into a column store
/// table's tree while a reader's snapshot holds the horizon before their
/// commit are not frozen by the maintenance the commit asks for; the table
/// stays noted, so once the reader ends, the maintenance its end asks for
/// freezes both groups, the tree left empty. A regression test (R-TEST-7):
/// the freeze that found too few rows made the table look not due, nothing
/// noted it again, and its rows stayed in the tree until a restart.
#[test]
fn a_freeze_that_waited_for_the_horizon_is_made_once_it_moves() {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER, V INTEGER) USING columnstore \
         WITH (COLUMNSTORE.GROUP_ROWS = 4096, COLUMNSTORE.LOAD = 'TREE')",
    )
    .unwrap();
    let (reader, writer) = (db.session("S"), db.session("S"));
    reader.run("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").unwrap();
    assert_eq!(rows(&reader, "SELECT COUNT(*) FROM T").unwrap(), ["0"]);
    let values: Vec<String> = (0..ROWS).map(|k| format!("({k}, {})", k % 7)).collect();
    writer.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    writer.commit().unwrap();
    db.run_due().unwrap();
    assert_eq!(in_tree(&writer), (ROWS * 2).to_string(), "committed past the reader's snapshot");
    reader.commit().unwrap();
    db.run_due().unwrap();
    assert_eq!(in_tree(&writer), "0", "frozen once the reader ended");
}
