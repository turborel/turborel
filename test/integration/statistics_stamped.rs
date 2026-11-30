//! The statistics of a table opened, gathered by the plan that first asks
//! for them (RULES.md D1092), are stamped when, as the maintenance's and
//! ANALYZE's passes are (D991).

use turborel::db::{Database, OpenOptions};
use turborel::threads::JobPolicy;

use crate::common::{Scratch, os, rows};

/// The rows of T.
const ROWS: usize = 300;

/// T's statistics as COLUMN_STATISTICS shows them: the rows they count,
/// and whether they are stamped when.
const SHOWN: &str = "SELECT DISTINCT ROW_COUNT, GATHERED IS NOT NULL FROM INFORMATION_SCHEMA.COLUMN_STATISTICS \
                     WHERE TABLE_NAME = 'T'";

/// The database in `dir`, its background work done only when a test asks.
fn open(dir: &std::path::Path) -> Database {
    let db = Database::new();
    db.open_files(&os(), dir, &OpenOptions::default()).unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D991, D1092: a table loaded and closed
/// with no statistics gathered has none stamped as it opens again; the
/// first asking gathers them, and they are stamped then, with no
/// maintenance run. A regression test (R-TEST-7): the first pass of a
/// table opened, made on the asking plan's thread, left GATHERED NULL
/// beside the statistics it gathered, until the maintenance gathered them
/// again.
#[test]
fn the_first_statistics_of_a_table_opened_are_stamped() {
    let scratch = Scratch::new("statistics-stamped");
    let dir = scratch.path("db");
    {
        let db = open(&dir);
        db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, V INTEGER)").unwrap();
        let a = db.session("A");
        let values: Vec<String> = (0..ROWS).map(|k| format!("({k}, {})", k % 5)).collect();
        a.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
        a.commit().unwrap();
        db.close().unwrap();
    }
    let db = open(&dir);
    let a = db.session("A");
    assert_eq!(rows(&a, SHOWN).unwrap(), [format!("{ROWS},TRUE")], "gathered as first asked, and stamped");
}
