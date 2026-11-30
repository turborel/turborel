//! A table of fewer rows than a refresh of its statistics waits for is
//! gathered all the same once a plan reads them (RULES.md D1464), so an
//! equality of a CHAR column with one of its values is estimated by its
//! statistics, padded as the column's values are compared.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;

/// The rows the Filter of `sql`'s physical plan is estimated to keep.
fn kept(s: &Session, sql: &str) -> String {
    let plan = s.physical_plan(sql, &Params::new()).unwrap();
    let line = plan.lines().find(|l| l.trim_start().starts_with("Filter")).unwrap_or_else(|| panic!("no filter in\n{plan}"));
    line.split("est. rows=").nth(1).unwrap_or_else(|| panic!("{line}")).trim_end_matches(')').to_owned()
}

/// Verifies: [DESIGN] (RULES.md D1464, D473, D31) a table of 25 rows,
/// fewer than a refresh waits for, is gathered by the maintenance once a
/// plan has read its statistics, and EXPLAIN then estimates an equality
/// of its CHAR(25) column with one of its values, written short or padded,
/// at 1 row of the column store and of the row store; where none were
/// gathered it was 0.
#[test]
fn a_small_table_is_gathered_once_a_plan_reads_it() {
    for store in ["USING columnstore", ""] {
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.schema(&format!(
            "CREATE SCHEMA AUTHORIZATION H
               CREATE TABLE N (K INTEGER NOT NULL, NAME CHAR(25), CONSTRAINT N_PK PRIMARY KEY (K)) {store}"
        ))
        .unwrap();
        let s = db.session("H");
        let names: Vec<String> =
            (0..25).map(|k| format!("({k}, '{}')", if k == 20 { "THE ONE".to_owned() } else { format!("NAME {k}") })).collect();
        s.run(&format!("INSERT INTO N VALUES {}", names.join(", "))).unwrap();
        s.commit().unwrap();
        db.maintain().unwrap();
        let one = "SELECT * FROM N WHERE NAME = 'THE ONE'";
        kept(&s, one);
        s.commit().unwrap();
        db.maintain().unwrap();
        assert_eq!(kept(&s, one), "1", "{store}");
        assert_eq!(kept(&s, "SELECT * FROM N WHERE NAME = 'THE ONE    '"), "1", "{store}: padded");
        assert_eq!(kept(&s, "SELECT * FROM N WHERE NAME = 'NAME 3'"), "1", "{store}");
    }
}
