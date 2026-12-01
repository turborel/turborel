//! \[DESIGN\] A full-text index's searches and its Rank read cut into parts
//! by row (RULES.md D1577, D1578). TEXT_MATCHES, CONTAINS and Rank's best
//! rows through the index, run on four threads in small morsels, give the
//! rows they give on one thread, of a table whose rows were changed so
//! some hold versions of other texts, and EXPLAIN names the cut.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::rows;

/// The rows of the table.
const ROWS: u32 = 4_000;

/// The words a text is made of.
const WORDS: [&str; 6] = ["amber", "birch", "cedar", "delta", "ember", "fjord"];

/// A session of user A over table T (K, B) of `ROWS` rows and its
/// full-text index TB, some rows changed since it was built, run on
/// `degree` threads in morsels of 64 rows.
fn table(degree: u32) -> Session {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, B VARCHAR(200))").unwrap();
    let s = db.session("A");
    for first in (0..ROWS).step_by(250) {
        let values: Vec<String> = (first..first + 250)
            .map(|k| {
                let words: Vec<&str> = (0..3).map(|i| WORDS[usize::try_from((k * 5 + i * 7) % 6).unwrap()]).collect();
                format!("({k}, 'row{k} {} grove{}')", words.join(" "), k % 13)
            })
            .collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    s.run("CREATE INDEX TB ON T (B) USING fulltext").unwrap();
    s.run("UPDATE T SET B = 'changed amber text' WHERE MOD(K, 97) = 3").unwrap();
    s.commit().unwrap();
    for set in ["SET EXECUTOR.MORSEL_ROWS = 64", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        s.run(set).unwrap();
    }
    s.run(&format!("SET EXECUTOR.DEGREE = {degree}")).unwrap();
    s
}

/// Verifies: [DESIGN] RULES.md D1578. TEXT_MATCHES and CONTAINS through a
/// full-text index, each with a filter beyond it, give on four threads
/// the rows they give alone, in order, and EXPLAIN shows the scan a part
/// cut by rows of the index. Regression test (R-TEST-7): a full-text
/// index scan was never a part.
#[test]
fn a_search_cut_by_row_gives_the_rows_it_gives_alone() {
    let (alone, parted) = (table(1), table(4));
    for sql in [
        "SELECT K FROM T WHERE TEXT_MATCHES(B, 'grove7') AND MOD(K, 3) = 1 ORDER BY K",
        "SELECT COUNT(*), SUM(K) FROM T WHERE TEXT_MATCHES(B, 'grove3 cedar') AND K > 100",
        r#"SELECT K FROM T WHERE CONTAINS(B, '"grove5" & NOT "birch"') = 1 AND MOD(K, 5) = 0 ORDER BY K"#,
        r#"SELECT COUNT(*) FROM T WHERE CONTAINS(B, '"grove1" | "grove2"') = 1 AND MOD(K, 2) = 0"#,
    ] {
        let shown = parted.physical_plan(sql, &Params::new()).unwrap();
        assert!(shown.contains("cut by rows of TB"), "{sql}:\n{shown}");
        let expected = rows(&alone, sql).unwrap();
        assert!(!expected.is_empty(), "{sql}");
        assert_eq!(rows(&parted, sql).unwrap(), expected, "{sql}");
    }
}

/// Verifies: [DESIGN] RULES.md D1578, D1579. Rank's best rows through the
/// index, read in parts by row on four threads, each part ranked by the
/// statement's statistics, are the rows and ranks it gives alone, bit for
/// bit, in its order.
#[test]
fn ranks_best_rows_read_in_parts_are_those_read_alone() {
    let (alone, parted) = (table(1), table(4));
    for (pattern, first) in [(r#""amber" | "fjord""#, 25), (r#""grove7""#, 40), (r#""cedar" & "delta""#, 10)] {
        let sql = format!("SELECT K, RANK(B, '{pattern}') FROM T ORDER BY RANK(B, '{pattern}') DESC FETCH FIRST {first} ROWS ONLY");
        let shown = parted.physical_plan(&sql, &Params::new()).unwrap();
        assert!(shown.contains("cut by rows of TB"), "{sql}:\n{shown}");
        let expected = rows(&alone, &sql).unwrap();
        assert_eq!(expected.len(), first, "{sql}");
        assert_eq!(rows(&parted, &sql).unwrap(), expected, "{sql}");
    }
}
