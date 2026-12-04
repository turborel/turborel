//! The first statistics of a table made, gathered by the plan that first
//! asks while the maintenance runs on threads of its own (RULES.md D3200).

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;

/// The rows of APP.T, of GRADE one of ten values.
const ROWS: u32 = 20_000;

/// A session of APP in a database of JOBS.POLICY `policy`, whose table T
/// holds `ROWS` rows just committed, no plan having read its statistics.
fn filled(policy: JobPolicy) -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(policy).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (ID INTEGER NOT NULL, GRADE INTEGER)").unwrap();
    let s = db.session("APP");
    let values: Vec<String> = (0..ROWS).map(|i| format!("({i}, {})", i % 10)).collect();
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    (db, s)
}

/// The rows the Filter of a plan of GRADE = 7 is estimated to keep.
fn kept(s: &Session) -> f64 {
    let plan = s.physical_plan("SELECT ID FROM T WHERE GRADE = 7", &Params::new()).unwrap();
    let line = plan.lines().find(|l| l.trim_start().starts_with("Filter")).unwrap_or_else(|| panic!("{plan}"));
    let est = line.split("est. rows=").nth(1).unwrap_or_else(|| panic!("{plan}"));
    est.trim_end_matches(')').parse().unwrap()
}

/// Verifies: [DESIGN] RULES.md D3200. While the maintenance runs on
/// threads of its own, a table just filled is planned by its statistics at
/// once, the first plan making the pass, so an equality of one of ten
/// values keeps a tenth of its rows. Under a policy that runs the
/// maintenance only as the program asks, the plan is made on the fixed
/// selectivities until that run, a hundredth. A regression test
/// (R-TEST-7). Planned before the maintenance thread's pass, the same
/// statement was planned on the fixed selectivities or on the statistics
/// as the threads came. MC/DC of the first pass takes AUTOMATIC (made)
/// against MANUAL (not).
#[test]
fn a_table_filled_is_planned_by_its_statistics_at_once() {
    let (_db, s) = filled(JobPolicy::Automatic);
    let tenth = f64::from(ROWS) / 10.0_f64;
    assert!((kept(&s) - tenth).abs() < tenth * 0.1_f64, "by the statistics: {}", kept(&s));
    let (_db, s) = filled(JobPolicy::Manual);
    assert!((kept(&s) - f64::from(ROWS) / 100.0_f64).abs() < 1.0_f64, "on the fixed selectivities: {}", kept(&s));
}
