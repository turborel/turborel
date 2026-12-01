//! Sort keys of conditions over two operands made columns of the operand
//! each reads (RULES.md D373, `optimizer/hoisting.rs`), and chains whose
//! conjuncts can raise enumerated as any other (RULES.md D15).

use turborel::optimizer::HOIST_SORT_KEYS;

use super::{COLUMNS, alike, compared, left, of_store, plan, tables};

/// The note EXPLAIN gives a chain the enumeration ordered.
const ENUMERATED: &str = "(join order by DPccp: ";

/// Verifies: [X3.135-1986 §5.20 GR2b, §5.21 GR2]; [ISO/IEC 9075:1992
/// §3.3.4.4]; [DESIGN] RULES.md D373, D300, D15. A chain written with a
/// product first, whose conjunct over two operands can raise, a quotient
/// by a column or a product of two operands' columns, is enumerated, as
/// that conjunct need not be evaluated on a pair another is false of. A
/// collated equality's sort keys, made columns of their operands, are a
/// hash join's keys, its rows alike with the rule on and off.
#[test]
fn chains_whose_conjuncts_can_raise_are_enumerated() {
    let (_db, s) = tables();
    let raising = [
        "SELECT A.V, D.Y, C.X FROM {C} C, {A} A, {D} D WHERE A.K = D.K AND D.Y = C.K AND A.V / (A.K + 1000) < C.X",
        "SELECT A.V, D.Y, C.X FROM {A} A, {D} D, {C} C WHERE A.K = D.K AND D.Y = C.K AND A.V * C.X > 0",
    ];
    for sql in raising {
        for prefix in ["", COLUMNS] {
            let query = of_store(sql, prefix);
            assert!(plan(&s, &query).contains(ENUMERATED), "{}", plan(&s, &query));
            compared(&s, HOIST_SORT_KEYS, &query);
        }
    }
    let collated = "SELECT A.V, B.W, C.X FROM {C} C, {A} A, {B} B WHERE A.K = B.K AND B.W = C.K AND A.S COLLATE CASE_INSENSITIVE = C.S";
    let keyed = alike(&s, HOIST_SORT_KEYS, collated);
    assert!(plan(&s, &of_store(collated, "")).contains("HashJoin A.S COLLATE CASE_INSENSITIVE"), "{keyed:?}");
}

/// Verifies: [ISO/IEC 9075:1992 §3.3.4.4, §7.11 GR1, §7.5 GR1c]; [DESIGN]
/// RULES.md D15, D313. A scalar subquery that may give more than one row,
/// unnested to a LEFT join of the chain and its `SINGLE`, gives the rows
/// it gives as written, and raises the error of more than one row of a
/// pair of the join, of a three-table query.
#[test]
fn single_rows_of_scalar_subqueries_raise_of_joined_pairs() {
    let (_db, s) = tables();
    let sql = "SELECT C.X, D.Y, Z.X FROM {C} C, {D} D, {Z} Z
        WHERE C.X = D.K AND Z.K = C.K AND C.K > (SELECT D2.Y FROM {D} D2 WHERE D2.K = C.X)";
    for prefix in ["", COLUMNS] {
        assert!(compared(&s, HOIST_SORT_KEYS, &of_store(sql, prefix)).starts_with('['));
    }
    let many = "SELECT C.X FROM {C} C, {D} D WHERE C.K = D.K AND C.X > (SELECT B2.W FROM {B} B2 WHERE B2.K = D.Y)";
    for prefix in ["", COLUMNS] {
        assert_eq!(compared(&s, HOIST_SORT_KEYS, &of_store(many, prefix)), "Cardinality", "more than one row");
    }
}

/// Verifies: [X3.135-1986 §5.20 GR2b, §5.9 GR5]; [ISO/IEC 9075:1992
/// §3.3.4.4]; [DESIGN] RULES.md D15, R-TEST-7. A conjunct that raises of
/// a pair the join gives raises, of an inner join, of an ON of the operand
/// that supplies nulls and of a part of two operands, of both stores.
#[test]
fn raising_conjuncts_raise_of_the_pairs_joined() {
    let (_db, s) = tables();
    let raising = [
        "SELECT Z.K FROM {Z} Z, {D} D WHERE Z.X / Z.Y > D.Y AND Z.K = D.K",
        "SELECT D.K FROM {D} D LEFT JOIN {Z} Z ON D.K = Z.K AND Z.X / Z.Y > D.Y",
        "SELECT Z.K FROM {Z} Z, {D} D WHERE Z.K = D.K AND D.Y / (Z.Y * D.K) >= 0",
    ];
    for sql in raising {
        for prefix in ["", COLUMNS] {
            assert_eq!(compared(&s, HOIST_SORT_KEYS, &of_store(sql, prefix)), "Data", "{sql}");
        }
    }
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR1c, GR5]; [DESIGN] RULES.md D373.
/// An ON's sort key of an outer join is hoisted, and a
/// part that is no sort key is left. The rows of each are alike with the
/// rule and without it.
#[test]
fn outer_joins_keep_their_rows_hoisted() {
    let (_db, s) = tables();
    alike(&s, HOIST_SORT_KEYS, "SELECT A.K, C.K FROM {A} A LEFT JOIN {C} C ON A.S COLLATE CASE_INSENSITIVE = C.S");
    let kept = [
        "SELECT Z.K, D.Y FROM {Z} Z LEFT JOIN {D} D ON Z.K = D.K AND Z.X / Z.Y > D.Y",
        "SELECT C.K, D.Y FROM {C} C LEFT JOIN {D} D ON C.X = D.K AND C.X + 1 > D.Y",
        "SELECT C.K, D.Y FROM {C} C FULL JOIN {D} D ON C.X = D.K AND C.X + 1 > D.Y",
    ];
    for sql in kept {
        left(&s, HOIST_SORT_KEYS, sql);
    }
}
