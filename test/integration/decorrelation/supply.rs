//! The correlated subqueries of six decision-support queries over small
//! tables of the columns they read. Dates are day numbers.

use turborel::db::Database;

use super::{both, unnested};
use crate::common::Rng;

/// Schema H. Its tables hold the columns the queries read.
const TABLES: &str = "CREATE SCHEMA AUTHORIZATION H
    CREATE TABLE REGION (R_ID INTEGER, R_NAME CHAR(10))
    CREATE TABLE NATION (N_ID INTEGER, N_NAME CHAR(10), N_REGION INTEGER)
    CREATE TABLE SUPPLIER (S_ID INTEGER, S_NAME CHAR(10), S_NATION INTEGER, S_BALANCE DECIMAL(12, 2))
    CREATE TABLE PART (P_ID INTEGER, P_NAME VARCHAR(20), P_BRAND CHAR(5), P_SIZE INTEGER)
    CREATE TABLE OFFERS (F_PART INTEGER, F_SUPPLIER INTEGER, F_ON_HAND INTEGER, F_COST DECIMAL(12, 2))
    CREATE TABLE CUSTOMER (C_ID INTEGER, C_PHONE CHAR(15), C_BALANCE DECIMAL(12, 2))
    CREATE TABLE ORDERS (O_ID INTEGER, O_CUSTOMER INTEGER, O_STATUS CHAR(1), O_DAY INTEGER, O_PRIORITY CHAR(8))
    CREATE TABLE LINES (L_ORDER INTEGER, L_PART INTEGER, L_SUPPLIER INTEGER, L_QUANTITY DECIMAL(12, 2),
        L_PRICE DECIMAL(12, 2), L_SHIPPED INTEGER, L_PROMISED INTEGER, L_RECEIVED INTEGER)";

/// The tables, filled from `seed`.
fn supply(seed: u64) -> Database {
    let db = Database::new();
    db.schema(TABLES).unwrap();
    let s = db.session("H");
    let mut rng = Rng::new(seed);
    let insert = |table: &str, rows: Vec<String>| {
        for row in rows {
            s.run(&format!("INSERT INTO {table} VALUES ({row})")).unwrap();
        }
    };
    insert("REGION", ["'EUROPE'", "'ASIA'"].iter().enumerate().map(|(k, n)| format!("{k}, {n}")).collect());
    insert("NATION", (0..4).map(|k| format!("{k}, '{}', {}", ["CANADA", "FRANCE", "SAUDI", "JAPAN"][k], k % 2)).collect());
    let mut rows = |n: usize, f: &mut dyn FnMut(&mut Rng, usize) -> String| (0..n).map(|k| f(&mut rng, k)).collect::<Vec<_>>();
    let suppliers = rows(8, &mut |r, k| format!("{k}, 'S{k}', {}, {}.50", r.below(4), r.below(900)));
    let parts = rows(12, &mut |r, k| format!("{k}, '{}{k}', 'B{}', {}", ["forest", "lemon"][r.below(2)], r.below(3), 10 + r.below(10)));
    let offers = rows(30, &mut |r, _| format!("{}, {}, {}, {}.25", r.below(12), r.below(8), r.below(60), r.below(20)));
    let customers = rows(10, &mut |r, k| format!("{k}, '{}-555', {}.00", 13 + r.below(20), i64::try_from(r.below(900)).unwrap() - 100));
    let orders =
        rows(25, &mut |r, k| format!("{k}, {}, '{}', {}, '{}-URG'", r.below(10), ["F", "O"][r.below(2)], r.below(200), r.below(5)));
    let lineitems = rows(80, &mut |r, _| {
        let (ship, commit) = (r.below(200), r.below(200));
        format!(
            "{}, {}, {}, {}.00, {}.00, {ship}, {commit}, {}",
            r.below(25),
            r.below(12),
            r.below(8),
            1 + r.below(30),
            r.below(500),
            ship + r.below(20)
        )
    });
    insert("SUPPLIER", suppliers);
    insert("PART", parts);
    insert("OFFERS", offers);
    insert("CUSTOMER", customers);
    insert("ORDERS", orders);
    insert("LINES", lineitems);
    s.commit().unwrap();
    db
}

/// The queries, each written with its correlated subqueries.
const QUERIES: &[(&str, &str)] = &[
    (
        "cheapest offer",
        "SELECT S_BALANCE, S_NAME, N_NAME, P_ID FROM PART, SUPPLIER, OFFERS, NATION, REGION
         WHERE P_ID = F_PART AND S_ID = F_SUPPLIER AND P_SIZE > 12 AND S_NATION = N_ID
         AND N_REGION = R_ID AND R_NAME = 'EUROPE'
         AND F_COST = (SELECT MIN(F_COST) FROM OFFERS, SUPPLIER, NATION, REGION
             WHERE P_ID = F_PART AND S_ID = F_SUPPLIER AND S_NATION = N_ID
             AND N_REGION = R_ID AND R_NAME = 'EUROPE')",
    ),
    (
        "late priorities",
        "SELECT O_PRIORITY, COUNT(*) FROM ORDERS WHERE O_DAY >= 20 AND O_DAY < 150
         AND EXISTS (SELECT * FROM LINES WHERE L_ORDER = O_ID AND L_PROMISED < L_RECEIVED)
         GROUP BY O_PRIORITY",
    ),
    (
        "small quantities",
        "SELECT SUM(L_PRICE) / 7.0 FROM LINES, PART WHERE P_ID = L_PART AND P_BRAND = 'B1'
         AND L_QUANTITY < (SELECT 0.5 * AVG(L_QUANTITY) FROM LINES WHERE L_PART = P_ID)",
    ),
    (
        "surplus offers",
        "SELECT S_NAME FROM SUPPLIER, NATION WHERE S_ID IN (SELECT F_SUPPLIER FROM OFFERS
             WHERE F_PART IN (SELECT P_ID FROM PART WHERE P_NAME LIKE 'forest%')
             AND F_ON_HAND > (SELECT 0.5 * SUM(L_QUANTITY) FROM LINES WHERE L_PART = F_PART
                 AND L_SUPPLIER = F_SUPPLIER AND L_SHIPPED >= 10 AND L_SHIPPED < 150))
         AND S_NATION = N_ID AND N_NAME = 'CANADA'",
    ),
    (
        "late suppliers",
        "SELECT S_NAME, COUNT(*) FROM SUPPLIER, LINES L1, ORDERS, NATION
         WHERE S_ID = L1.L_SUPPLIER AND O_ID = L1.L_ORDER AND O_STATUS = 'F'
         AND L1.L_RECEIVED > L1.L_PROMISED
         AND EXISTS (SELECT * FROM LINES L2 WHERE L2.L_ORDER = L1.L_ORDER AND L2.L_SUPPLIER <> L1.L_SUPPLIER)
         AND NOT EXISTS (SELECT * FROM LINES L3 WHERE L3.L_ORDER = L1.L_ORDER AND L3.L_SUPPLIER <> L1.L_SUPPLIER
             AND L3.L_RECEIVED > L3.L_PROMISED)
         AND S_NATION = N_ID AND N_NAME = 'SAUDI'
         GROUP BY S_NAME",
    ),
    (
        "idle customers",
        "SELECT PREFIX, COUNT(*), SUM(C_BALANCE) FROM (SELECT SUBSTRING(C_PHONE FROM 1 FOR 2) AS PREFIX, C_BALANCE
             FROM CUSTOMER WHERE SUBSTRING(C_PHONE FROM 1 FOR 2) IN ('13', '17', '18', '23', '29', '30', '31')
             AND C_BALANCE > (SELECT AVG(C_BALANCE) FROM CUSTOMER WHERE C_BALANCE > 0.00
                 AND SUBSTRING(C_PHONE FROM 1 FOR 2) IN ('13', '17', '18', '23', '29', '30', '31'))
             AND NOT EXISTS (SELECT * FROM ORDERS WHERE O_CUSTOMER = C_ID)) AS SALES
         GROUP BY PREFIX",
    ),
];

/// Verifies: [X3.135-1986 §5.11 GR1, §5.13 GR2, §5.17 GR2, §5.21 GR3]
/// (RULES.md D312 to D314) the six queries' correlated subqueries are
/// unnested, and each query's rows are the same as when they run for each
/// binding. They are the scalar set functions of the cheapest offer and
/// the small quantities, the EXISTS of the late priorities, the surplus
/// offers' IN of a subquery whose own subquery is correlated, the late
/// suppliers' EXISTS and NOT EXISTS correlated by an inequality, and the
/// idle customers' NOT EXISTS beside an uncorrelated scalar subquery.
#[test]
fn decision_support_subqueries_are_unnested() {
    for seed in [0x5EED_7C40_0000_0001, 0x5EED_7C40_0000_0002] {
        let db = supply(seed);
        let s = db.session("H");
        for (name, q) in QUERIES {
            assert!(unnested(&s, q), "{name}: {}", s.explain(q, &turborel::params::Params::new()).unwrap());
            let (on, off) = both(&db, &s, q);
            assert!(on.is_ok(), "{name}: {on:?}");
            assert_eq!(on, off, "{name}");
        }
    }
}

/// Verifies: [X3.135-1986 §5.21 GR3] (RULES.md D310, D312, D1060) a join
/// whose WHERE has a correlated scalar subquery of a set function
/// keeps its equality a join once the subquery is unnested, not a product
/// of its tables, with the rows it has nested. This holds of a column whose sum may pass an exact number's digits,
/// by the domain of bindings, and of one of few digits, by a grouping
/// joined with no domain and no product.
#[test]
fn a_join_beside_a_correlated_subquery_stays_a_join() {
    for (quantity, by_domain) in [("DECIMAL(38, 0)", true), ("INTEGER", false)] {
        let db = Database::new();
        db.schema(&format!(
            "CREATE SCHEMA AUTHORIZATION J CREATE TABLE P (K INTEGER, B CHAR(2)) CREATE TABLE L (K INTEGER, Q {quantity}, M INTEGER)"
        ))
        .unwrap();
        let s = db.session("J");
        let parts: Vec<String> = (0..200).map(|k| format!("({k}, 'B{}')", k % 4)).collect();
        s.run(&format!("INSERT INTO P VALUES {}", parts.join(", "))).unwrap();
        let lines: Vec<String> = (0..2000).map(|n| format!("({}, {}, {n})", (n * 7) % 200, (n * 13) % 50)).collect();
        s.run(&format!("INSERT INTO L VALUES {}", lines.join(", "))).unwrap();
        s.commit().unwrap();
        let q = "SELECT COUNT(*) FROM P, L WHERE P.K = L.K AND P.B = 'B1' AND L.Q < (SELECT AVG(L2.Q) FROM L L2 WHERE L2.K = P.K)";
        let plan = s.explain(q, &turborel::params::Params::new()).unwrap();
        let physical = plan.split("-- physical:").nth(1).unwrap();
        assert!(unnested(&s, q), "{plan}");
        let joined = physical.contains("HashJoin L.K = P.K") || physical.contains("HashJoin P.K = L.K");
        // A product is left only of the domain's rows with the one row that says L has any.
        let lines: Vec<&str> = physical.lines().collect();
        let products = lines.iter().enumerate().filter(|(_, l)| l.contains("Cartesian product"));
        // The one row is either operand, as a DISTINCT of a constant is estimated at one row (D1082).
        let distinct = |at: usize| lines.get(at).is_some_and(|l| l.trim() == "Distinct");
        let guarded = products.clone().all(|(i, _)| distinct(i + 1) || distinct(i + 2));
        assert!(joined && guarded && products.count() == if by_domain { 2 } else { 0 }, "{plan}");
        assert_eq!(physical.contains("TRAILING_SPACES"), by_domain, "{plan}");
        let (on, off) = both(&db, &s, q);
        assert_eq!(on, off);
    }
}
