//! Subqueries of existence made semi joins and antijoins (RULES.md D540,
//! D541). Each query's rows are those of the subquery run for each row,
//! and of the subquery unnested as an outer join.

use turborel::db::{Database, Session};
use turborel::optimizer::SEMI_JOINS;
use turborel::params::Params;
use turborel::value::{Decimal, Value};

use super::{both, outcome, random_tables};
use crate::common::set_rule;

/// The forms made semi joins or antijoins, each with the operator EXPLAIN
/// shows, over R and S of `random_tables`.
const SEMI: &[(&str, &str)] = &[
    ("SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K)", "Semi"),
    ("SELECT K, V FROM R WHERE NOT EXISTS (SELECT * FROM S WHERE S.K = R.K)", "Anti"),
    ("SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K AND S.W > R.V)", "Semi"),
    ("SELECT K, V FROM R WHERE NOT EXISTS (SELECT * FROM S WHERE S.K = R.K AND S.W <> R.V)", "Anti"),
    ("SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K AND S.C = R.C)", "Semi"),
    ("SELECT K, V FROM R WHERE NOT EXISTS (SELECT * FROM S WHERE S.K = R.K AND S.C = R.C AND S.W > 0)", "Anti"),
    ("SELECT K, V FROM R WHERE V IN (SELECT W FROM S WHERE S.K = R.K)", "Semi"),
    ("SELECT K, V FROM R WHERE V IN (SELECT W FROM S)", "Semi"),
    ("SELECT K, V FROM R WHERE (K, V) IN (SELECT K, W FROM S)", "Semi"),
    ("SELECT K, V FROM R WHERE V NOT IN (SELECT W FROM S WHERE S.K = R.K)", "Anti"),
    ("SELECT K, V FROM R WHERE V = ANY (SELECT W FROM S WHERE S.K = R.K)", "Semi"),
    ("SELECT K, V FROM R WHERE V < ALL (SELECT W FROM S WHERE S.K = R.K)", "Anti"),
    ("SELECT K, V FROM R WHERE V >= SOME (SELECT W FROM S WHERE S.C = R.C)", "Semi"),
    ("SELECT K, V FROM R WHERE V > 0 AND EXISTS (SELECT DISTINCT W FROM S WHERE S.K = R.K)", "Semi"),
    ("SELECT K, W FROM S AS R WHERE EXISTS (SELECT * FROM R AS X WHERE X.K = R.K)", "Semi"),
    ("SELECT K, W FROM S AS R WHERE NOT EXISTS (SELECT * FROM R AS X WHERE X.K = R.K AND X.V < R.W)", "Anti"),
    ("SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.W > R.V)", "Semi"),
    ("SELECT K, V FROM R WHERE NOT EXISTS (SELECT * FROM S WHERE S.W > R.V)", "Anti"),
    ("SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K AND EXISTS (SELECT * FROM R AS X WHERE X.V = S.W))", "Semi"),
    ("SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K) AND NOT EXISTS (SELECT * FROM S WHERE S.W = R.V)", "Anti"),
    ("SELECT K FROM R GROUP BY K HAVING EXISTS (SELECT * FROM S WHERE S.K = R.K AND S.W > 3)", "Semi"),
    ("SELECT K, V FROM R WHERE EXISTS (SELECT S.K FROM S, R AS X WHERE S.K = R.K AND X.V = S.W)", "Semi"),
    // Uncorrelated, negated or of ALL (RULES.md D1065).
    ("SELECT K, V FROM R WHERE V NOT IN (SELECT W FROM S)", "Anti"),
    ("SELECT K, V FROM R WHERE V NOT IN (SELECT W FROM S WHERE S.C LIKE '%a%' AND W IS NOT NULL)", "Anti"),
    ("SELECT K, V FROM R WHERE V <> ALL (SELECT W FROM S WHERE W > 1)", "Anti"),
    ("SELECT K, V FROM R WHERE NOT (V > ALL (SELECT W FROM S WHERE W IS NOT NULL))", "Semi"),
];

/// Forms made no semi join. EXISTS under OR is one a semi join does not
/// decide alone. A quantified comparison in a select list is a mark join.
const NOT_SEMI: &[&str] = &[
    "SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K) OR V > 2",
    "SELECT K, (V IN (SELECT W FROM S WHERE S.K = R.K)) FROM R",
];

/// The physical plan of `sql`.
fn physical(s: &Session, sql: &str) -> String {
    let plan = s.explain(sql, &Params::new()).unwrap_or_else(|e| panic!("{sql}: {e}"));
    plan.split("-- physical:").nth(1).unwrap_or_default().to_owned()
}

/// The rows of `sql` with OPTIMIZER.SEMI_JOINS OFF, unnested otherwise.
fn joined_otherwise(db: &Database, s: &Session, sql: &str) -> Result<Vec<String>, turborel::error::Code> {
    set_rule(db, SEMI_JOINS, false);
    let rows = outcome(s, sql);
    set_rule(db, SEMI_JOINS, true);
    rows
}

/// The rows of `sql` read by batches, counted and grouped as a set
/// function reads them, and read row by row (EXECUTOR.BATCHES OFF).
fn both_paths(s: &Session, sql: &str) -> (Result<Vec<String>, turborel::error::Code>, Result<Vec<String>, turborel::error::Code>) {
    let counted = format!("SELECT COUNT(*), MIN(K), MAX(K) FROM ({sql}) AS Q");
    let batched = outcome(s, &counted);
    s.run("SET EXECUTOR.BATCHES = 'OFF'").unwrap();
    let rows = outcome(s, &counted);
    s.run("SET EXECUTOR.BATCHES = 'ON'").unwrap();
    (batched, rows)
}

/// Verifies: [X3.135-1986 §5.16 GR2, §5.17 GR2, GR3] (RULES.md D540, D541)
/// every form made a semi join or an antijoin shows it in EXPLAIN. It has
/// the rows the subquery has run for each row, and unnested as an outer
/// join. This holds over random tables of nulls, duplicates and trailing
/// spaces, with the right built and the left, of an index and of none, and
/// with a work area small enough that the hashed rows spill.
#[test]
fn semi_joins_match_the_subqueries() {
    for seed in [0x5E41_0000_0000_0001, 0x5E41_0000_0000_0002, 0x5E41_0000_0000_0003] {
        let db = random_tables(seed);
        let s = db.session("A");
        for indexed in [false, true] {
            if indexed {
                s.commit().unwrap();
                s.run("CREATE INDEX SK ON S (K)").unwrap();
                s.run("CREATE INDEX RK ON R (K)").unwrap();
                s.commit().unwrap();
            }
            for (q, op) in SEMI {
                let shown = physical(&s, q);
                assert!(shown.contains(op) && !shown.contains("Subquery"), "{q}\n{shown}");
                let (on, off) = both(&db, &s, q);
                assert_eq!(on, off, "{q}");
                assert_eq!(on, joined_otherwise(&db, &s, q), "{q}");
                let (batched, rows) = both_paths(&s, q);
                assert_eq!(batched, rows, "by batches: {q}");
            }
            for q in NOT_SEMI {
                let shown = physical(&s, q);
                assert!(!shown.contains("SemiJoin") && !shown.contains("Anti"), "{q}\n{shown}");
                let (on, off) = both(&db, &s, q);
                assert_eq!(on, off, "{q}");
            }
        }
        // A conjunct that can raise is judged of the pairs the keys match
        // (RULES.md D15). Where none of them raises, the rows are those of
        // the conjunct made one that cannot.
        let raising = "SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K AND 10 / S.W > 1)";
        let safe =
            "SELECT K, V FROM R WHERE EXISTS (SELECT * FROM S WHERE S.K = R.K AND CASE WHEN S.W = 0 THEN FALSE ELSE 10 / S.W > 1 END)";
        assert!(physical(&s, raising).contains("SemiJoin"), "{}", physical(&s, raising));
        if let Ok(found) = outcome(&s, raising) {
            assert_eq!(Ok(found), outcome(&s, safe), "{raising}");
        }
        // Of a NOT IN, a row the antijoin keeps has every value compared,
        // so where a value raises, every row kept raises it. The antijoin
        // may have dropped each row by a match before it, and keep none.
        let values = "SELECT K, V FROM R WHERE V NOT IN (SELECT 10 / (W - 9) FROM S)";
        assert!(physical(&s, values).contains("Anti"), "{}", physical(&s, values));
        let (on, off) = both(&db, &s, values);
        let raised = Err(turborel::error::Code::Data);
        assert!(on == off || off == raised && on == Ok(Vec::new()), "{values}: {on:?} {off:?}");
        db.set_setting("MEMORY.WORK_BYTES", &Value::Exact(Decimal::new(65_536, 0))).unwrap();
        for (q, _) in SEMI {
            let (on, off) = both(&db, &s, q);
            assert_eq!(on, off, "spilled: {q}");
            let (batched, rows) = both_paths(&s, q);
            assert_eq!(batched, rows, "spilled, by batches: {q}");
        }
    }
}

/// Verifies: [ISO/IEC 9075:1992 §8.7 GR2; X3.135-1986 §5.16 GR2] NOT IN
/// as an antijoin keeps a row only if no value of its binding's set
/// equals or may equal it. A null among them, or its own null of a set not
/// empty, keeps none. Of an empty set it keeps the row, null or not.
#[test]
fn not_in_with_nulls_as_an_antijoin() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE R (K INTEGER, V INTEGER) CREATE TABLE S (K INTEGER, W INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO R VALUES (1, 1), (2, 1), (3, 1), (NULL, 1), (2, NULL), (3, NULL)").unwrap();
    s.run("INSERT INTO S VALUES (1, 2), (1, NULL), (2, 1), (4, 5), (4, 6)").unwrap();
    let q = "SELECT K, V FROM R WHERE V NOT IN (SELECT W FROM S WHERE S.K = R.K)";
    assert!(physical(&s, q).contains("Anti"), "{q}");
    let want: Vec<String> = ["-,[1]", "[3],-", "[3],[1]"].iter().map(|r| (*r).to_owned()).collect();
    let (on, off) = both(&db, &s, q);
    assert_eq!(on, Ok(want.clone()));
    assert_eq!(off, Ok(want));
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR4, GR5b; X3.135-1986 §5.16 GR2]
/// (RULES.md D540) a semi join keyed on a LEFT join's right columns, read
/// by batches, of a right operand none of whose rows is kept, has the rows
/// it has read row by row and of the subquery run for each row. The right
/// columns of the join's batches, all null, are there to be hashed.
#[test]
fn exists_of_an_outer_joins_nulls() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE B (N INTEGER, G INTEGER) CREATE TABLE C (N INTEGER, G INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO B VALUES (1, 1), (2, 2), (12, NULL)").unwrap();
    s.run("INSERT INTO C VALUES (1, 1), (2, 2)").unwrap();
    for bound in ["11", "0"] {
        let q =
            format!("SELECT X.N FROM B X LEFT JOIN C Y ON X.N = Y.N AND Y.N > {bound} WHERE EXISTS (SELECT * FROM B S WHERE S.G = Y.G)");
        assert!(physical(&s, &q).contains("SemiJoin"), "{q}");
        let (batched, rows) = both_paths(&s, &q.replace("SELECT X.N", "SELECT X.N AS K"));
        assert_eq!(batched, rows, "{q}");
        let (on, off) = both(&db, &s, &q);
        assert_eq!(on, off, "{q}");
        assert_eq!(on.map(|r| r.len()), Ok(if bound == "0" { 2 } else { 0 }), "{q}");
    }
}

/// Verifies: [DESIGN] (RULES.md D540) the shapes of the decision-support
/// queries of late priorities and late suppliers are planned as semi
/// joins and antijoins. The first's EXISTS of the orders' lines is a semi
/// join hashed on the order key. The second's NOT EXISTS of another
/// supplier's late line is an antijoin, and no subquery is left. Each has
/// the rows it has nested.
#[test]
fn decision_support_shapes_explained() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION H CREATE TABLE ORDERS (O_ID INTEGER, O_PRIORITY CHAR(8))
         CREATE TABLE LINES (L_ORDER INTEGER, L_SUPPLIER INTEGER, L_PROMISED INTEGER, L_RECEIVED INTEGER)",
    )
    .unwrap();
    let s = db.session("H");
    for o in 0..40 {
        s.run(&format!("INSERT INTO ORDERS VALUES ({o}, 'P{}')", o % 5)).unwrap();
        for l in 0..(o % 4) {
            s.run(&format!("INSERT INTO LINES VALUES ({o}, {l}, {}, {})", o + l, o + 2 * l)).unwrap();
        }
    }
    s.commit().unwrap();
    let priorities = "SELECT O_PRIORITY, COUNT(*) FROM ORDERS WHERE EXISTS
        (SELECT * FROM LINES WHERE L_ORDER = O_ID AND L_PROMISED < L_RECEIVED) GROUP BY O_PRIORITY";
    let shown = physical(&s, priorities);
    assert!(shown.contains("SemiJoin") && shown.contains("hashed on"), "{shown}");
    let late = "SELECT L1.L_SUPPLIER FROM LINES AS L1 WHERE L1.L_RECEIVED > L1.L_PROMISED
        AND EXISTS (SELECT * FROM LINES AS L2 WHERE L2.L_ORDER = L1.L_ORDER AND L2.L_SUPPLIER <> L1.L_SUPPLIER)
        AND NOT EXISTS (SELECT * FROM LINES AS L3 WHERE L3.L_ORDER = L1.L_ORDER AND L3.L_SUPPLIER <> L1.L_SUPPLIER
            AND L3.L_RECEIVED > L3.L_PROMISED)";
    let shown = physical(&s, late);
    assert!(shown.contains("SemiJoin") && shown.contains("AntiJoin") && !shown.contains("Subquery"), "{shown}");
    for q in [priorities, late] {
        let (on, off) = both(&db, &s, q);
        assert_eq!(on, off, "{q}");
    }
}
