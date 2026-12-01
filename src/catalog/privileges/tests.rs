//! Unit tests of how often a view's derived privileges are found.

use super::FOUND;
use crate::db::Database;

/// The times the applicable privileges were found as each view of a chain
/// of `n`, each on the one before, was defined, in order.
fn found_defining(n: usize) -> Vec<usize> {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (ID INTEGER)").unwrap();
    let a = db.session("A");
    a.run("CREATE VIEW V0 AS SELECT ID FROM T").unwrap();
    (1..n)
        .map(|k| {
            let before = FOUND.with(std::cell::Cell::get);
            a.run(&format!("CREATE VIEW V{k} AS SELECT ID FROM V{}", k.saturating_sub(1))).unwrap();
            FOUND.with(std::cell::Cell::get).saturating_sub(before)
        })
        .collect()
}

/// Verifies: [DESIGN] RULES.md D1473. Defining a view of a chain expands
/// each view below it, and each finds the privileges on what it reads once
/// for each view below that, so the times grow with the square of the
/// view's depth and no faster. The deepest view of the chain finds them at
/// most the square of its depth times as often as the first.
///
/// Regression test (R-TEST-7). It fails without the fix, where SELECT and
/// REFERENCES each found those on the view below, so the times doubled at
/// each view.
#[test]
fn a_chain_of_views_finds_privileges_as_often_as_it_is_long() {
    let found = found_defining(crate::binder::MAX_EXPANDED);
    let (first, last) = (found.first().copied().unwrap(), found.last().copied().unwrap());
    assert!(first > 0, "{found:?}");
    assert!(last <= first.saturating_mul(found.len()).saturating_mul(found.len()), "{found:?}");
}
