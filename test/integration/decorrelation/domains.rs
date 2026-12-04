//! Many correlated subqueries of one select list, each unnested by its
//! domain of bindings (RULES.md D312, D2840). Each is a set function of a
//! window over the rows of the outer row's group, which takes the general
//! case.

use turborel::db::{Database, Session};
use turborel::params::Params;

use super::{both, unnested};

/// Schema A. T holds four groups of numbers, nulls among them.
fn grouped() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (G INTEGER, V INTEGER)").unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1, 1), (1, 2), (1, NULL), (1, 4), (2, 0), (2, 5), (2, 5), (2, 9), (3, NULL), (4, 3)").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// The select list of `k` subqueries, the least V of each group whose
/// cumulative distribution reaches the subquery's own fraction.
fn query(k: usize) -> String {
    let subqueries: Vec<String> = (1..=k)
        .map(|i| {
            format!(
                "(SELECT MIN(C) FROM (SELECT C, CUME_DIST() OVER (ORDER BY C) FROM \
                 (SELECT V FROM T AS T2 WHERE T2.G = T.G AND V IS NOT NULL) AS X (C)) AS Y (C, D) WHERE D >= {i}E0 / {k}E0)"
            )
        })
        .collect();
    format!("SELECT G, {} FROM T GROUP BY G", subqueries.join(", "))
}

/// The lines of the optimized plan of `sql`.
fn optimized(s: &Session, sql: &str) -> usize {
    let plan = s.explain(sql, &Params::new()).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let after = plan.split("-- optimized:").nth(1).unwrap_or_default();
    after.split("-- physical:").next().unwrap_or_default().lines().count()
}

/// Verifies: [DESIGN] RULES.md D2840, D312. A select list of 2, 4 and 8
/// correlated subqueries, each a set function over a window of its outer
/// row's group, is unnested whole, with the rows it gives nested, and
/// each subquery adds as many lines to the optimized plan as the one
/// before it, so the plan grows with the subqueries and not as twice the
/// plan before each. Regression test (R-TEST-7). The domain of each
/// subquery after the first was made of the joins the earlier ones were
/// unnested into, so each copied all of them, and twelve such subqueries
/// took minutes to plan.
#[test]
fn each_subquery_of_a_select_list_adds_one_domain_d2840() {
    let (db, a) = grouped();
    for k in [2, 4, 8] {
        let sql = query(k);
        assert!(unnested(&a, &sql), "{k} subqueries unnested");
        let (flat, nested) = both(&db, &a, &sql);
        assert_eq!(flat, nested, "{k} subqueries");
        assert_eq!(flat.map(|rows| rows.len()), Ok(4), "{k} subqueries");
    }
    let lines = [2, 4, 8].map(|k| optimized(&a, &query(k)));
    let (first, then) = (lines[1].saturating_sub(lines[0]), lines[2].saturating_sub(lines[1]));
    assert!(then <= first.saturating_mul(2), "lines of 2, 4 and 8 subqueries: {lines:?}");
}
