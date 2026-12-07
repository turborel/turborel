//! The examples of the Operator's Guide's section of the transactions over
//! ranges shown, run as printed, on three ranges of a spanning database in
//! this process, each range's writer a database whose branches are served
//! over links of channels (`turborel_test_support::spans`).

use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::span::wire::COMMIT;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use super::{Client, Example};

/// The chapter.
const PAGE: &str = "operator/14-cluster.md";
/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION OWNER CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

/// The examples of the section, in order.
fn examples() -> Vec<(String, Option<String>)> {
    let text = super::text_of(PAGE);
    let (_, from) = text.split_once("\n### Transactions over ranges shown\n").unwrap();
    let within = from.split("\n## ").next().unwrap_or_default();
    super::examples_in(within)
        .into_iter()
        .filter_map(|example| if let Example::Sql { sql, shown } = example { Some((sql, shown)) } else { None })
        .collect()
}

/// A range's writer's database, owned by OWNER.
fn owned() -> Database {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db
}

/// Range `own`'s ranger, reaching the others of `dbs`.
fn reaching(dbs: &[Database; 3], own: u64) -> Arc<LocalRanges> {
    let ranger = LocalRanges::new(own);
    for (range, db) in (1..).zip(dbs) {
        if range != own {
            ranger.hold(range, db);
        }
    }
    ranger
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D4252 to D4254. A transaction
/// over ranges 1, 2 and 3 commits from range 1's writer, its COMMIT to
/// range 2 lost with its link. Range 1's CLUSTER_TRANSACTIONS shows the
/// decision kept for range 2, range 2's RANGES.TXNS its branch prepared,
/// and once range 2 asked range 1, its views show it committed.
#[test]
fn the_transactions_over_ranges_shown_run_as_printed() {
    let dbs = [owned(), owned(), owned()];
    let t = QualifiedName { auth: "OWNER".into(), ident: "T".into() };
    let ranges = reaching(&dbs, 1);
    dbs[0].set_ranger(Some(Arc::<LocalRanges>::clone(&ranges) as Arc<dyn Ranger>)).unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let tag = dbs[0].span_tag(&t).unwrap().unwrap();
    for (own, db) in (2..).zip(&dbs[1..]) {
        db.session("OWNER").set_span_tags(vec![(t.clone(), tag)]).unwrap();
        db.schema(SCHEMA).unwrap();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_ranger(Some(reaching(&dbs, own) as Arc<dyn Ranger>)).unwrap();
    }
    let key = |k: i128| dbs[0].span_key(&t, &[Value::Exact(Decimal::new(k, 0))]).unwrap();
    let (low, high) = (key(1000), key(5000));
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(low.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low, high: Some(high.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: high, high: None }, (2, 0))).unwrap();
    let s = dbs[0].session("OWNER");
    s.run("INSERT INTO T VALUES (60, 1), (1700, 2), (8000, 3)").unwrap();
    ranges.cut_at(COMMIT);
    s.commit().unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    let all = examples();
    assert_eq!(all.len(), 3, "the section shows its examples' output");
    // The first on range 1, the others on range 2, the last once range 2
    // learned the decision.
    let on = [0, 1, 1];
    for (n, (sql, printed)) in all.iter().enumerate() {
        if n == 2 {
            dbs[1].run_due().unwrap();
            assert!(dbs[1].prepared_branches().is_empty(), "range 2 learned the decision");
        }
        let shown = Client::of(&dbs[on[n]], "OWNER").shown(sql);
        assert_eq!(Some(shown.as_str()), printed.as_deref(), "{PAGE}, example {n}:\n{sql}");
    }
}
