//! Joins (RULES.md D35), the rows of a product that its conditions keep,
//! however the planner computes them. These are `[DESIGN]` requirements on
//! the plan; the standard governs only the rows [X3.135-1986 §5.20 GR2b,
//! §5.21 GR2]. Each query is checked against the same query written so that
//! the plan is a nested loop. `+ 0` makes an equality one that can raise an
//! error, which the planner leaves to be evaluated on every pair.

use turborel::db::{Database, Session};
use turborel::error::Code;
use turborel::params::Params;
use turborel::value::Value;

use crate::common::{both_ways, code, exec, rows, sorted};

/// Schema J, of numbers exact (A), approximate (B) and exact again (E), and
/// strings of two lengths (C, D), with nulls and repeated keys.
fn joins() -> Database {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION J
           CREATE TABLE A (K DECIMAL(5,2), N INTEGER)
           CREATE TABLE B (K FLOAT, N INTEGER)
           CREATE TABLE E (K INTEGER, N INTEGER)
           CREATE TABLE C (S CHAR(4), N INTEGER)
           CREATE TABLE D (S CHAR(2), N INTEGER)",
    )
    .unwrap();
    let s = db.session("J");
    for sql in [
        "INSERT INTO A VALUES (1.50, 1)",
        "INSERT INTO A VALUES (2, 2)",
        "INSERT INTO A VALUES (NULL, 3)",
        "INSERT INTO A VALUES (3, 4)",
        "INSERT INTO A VALUES (2.00, 5)",
        "INSERT INTO B VALUES (1.5E0, 10)",
        "INSERT INTO B VALUES (2E0, 20)",
        "INSERT INTO B VALUES (NULL, 30)",
        "INSERT INTO B VALUES (4E0, 40)",
        "INSERT INTO B VALUES (2E0, 50)",
        "INSERT INTO E VALUES (2, 7)",
        "INSERT INTO E VALUES (3, 8)",
        "INSERT INTO C VALUES ('AB', 1)",
        "INSERT INTO C VALUES ('AB  ', 2)",
        "INSERT INTO C VALUES ('X', 3)",
        "INSERT INTO D VALUES ('AB', 4)",
        "INSERT INTO D VALUES ('X ', 5)",
        "INSERT INTO D VALUES (NULL, 6)",
    ] {
        s.run(sql).unwrap();
    }
    s.commit().unwrap();
    db
}

/// The rows of `sql`, sorted, checked against those of `nested`, the same
/// query of an equality made a difference of approximate numbers compared
/// with zero, which no join hashes; and the plan of `sql`. No ORDER BY is
/// written, so the rows may come in any order.
fn same_rows(s: &Session, sql: &str, nested: &str) -> (Vec<String>, String) {
    let found = sorted(s, sql);
    let reference = sorted(s, nested);
    let nested_plan = s.physical_plan(nested, &Params::new()).unwrap();
    assert_eq!(found, reference, "{sql}");
    let plan = s.physical_plan(sql, &Params::new()).unwrap();
    assert_ne!(nested_plan, plan, "{nested} is planned otherwise");
    (found, plan)
}

/// Verifies: [DESIGN] RULES.md D35. An equality of a column of each operand
/// of a product is a hash join, which keeps the pairs whose values are equal
/// [X3.135-1986 §5.11]. An exact and an approximate number match by
/// algebraic value (GR4), strings with padding (GR5), and a null never
/// (GR2). Each repeated key matches each.
#[test]
fn equalities_are_hash_joins() {
    let db = joins();
    let s = db.session("J");
    let cases = [
        ("SELECT A.N, B.N FROM A, B WHERE A.K = B.K", "SELECT A.N, B.N FROM A, B WHERE A.K + 0E0 - (B.K) = 0", 5),
        ("SELECT A.N, B.N FROM A, B WHERE B.K = A.K", "SELECT A.N, B.N FROM A, B WHERE B.K + 0E0 - (A.K) = 0", 5),
        ("SELECT A.N, E.N FROM A, E WHERE A.K = E.K", "SELECT A.N, E.N FROM A, E WHERE A.K + 0E0 - (E.K) = 0", 3),
        ("SELECT C.N, D.N FROM C, D WHERE C.S = D.S", "SELECT C.N, D.N FROM C, D WHERE CASE WHEN C.S = D.S THEN 1 END = 1", 3),
        (
            "SELECT A.N, B.N FROM A, B WHERE A.K = B.K AND (A.N = 1 OR B.N = 50)",
            "SELECT A.N, B.N FROM A, B WHERE A.K + 0E0 - (B.K) = 0 AND (A.N = 1 OR B.N = 50)",
            3,
        ),
        (
            "SELECT A.N, B.N, E.N FROM A, B, E WHERE A.K = B.K AND B.K = E.K",
            "SELECT A.N, B.N, E.N FROM A, B, E WHERE A.K + 0E0 - (B.K) = 0 AND B.K = E.K",
            4,
        ),
    ];
    for (sql, nested, n) in cases {
        let (found, plan) = same_rows(&s, sql, nested);
        assert_eq!(found.len(), n, "{sql}: {found:?}");
        assert!(plan.contains("HashJoin"), "{sql}: {plan}");
    }
}

/// Verifies: [DESIGN] [ISO/IEC 9075:1992 §3.3.4.4] RULES.md D15. A
/// condition that can raise an error, of the columns of both operands, is
/// a hash join on its equality, judged of the pairs whose keys are equal,
/// as a pair they are not true of need not have it evaluated. It raises
/// of a pair the join gives.
#[test]
fn a_condition_that_can_raise_is_a_hash_join() {
    let db = joins();
    let s = db.session("J");
    let plan = s.physical_plan("SELECT A.N FROM A, B WHERE A.K = B.K AND A.N / B.N > 0", &Params::new()).unwrap();
    assert!(plan.contains("HashJoin"), "{plan}");
    assert_eq!(code(&s, "SELECT A.N FROM A, B WHERE A.K = B.K AND A.N / (B.N - B.N) > 0"), Code::Data);
}

/// Verifies: [DESIGN] RULES.md D35. The operands of a product are joined in
/// the order estimated cheapest, not the FROM clause's. Two large tables
/// each joined to a small one are joined through it, not paired first. The
/// rows, and their columns' order, are the same. A table whose order an
/// ORDER BY asks for stays first, where its order can be kept.
#[test]
fn products_are_joined_in_the_cheapest_order() {
    let db = large_and_small();
    let s = db.session("J");
    let sql = "SELECT T.V, U.W, S.K FROM T, U, S WHERE T.K = S.K AND U.K = S.K";
    let nested = "SELECT T.V, U.W, S.K FROM T, U, S WHERE T.K + 0E0 - (S.K) = 0 AND U.K = S.K";
    let (found, plan) = same_rows(&s, sql, nested);
    assert_eq!(found, vec!["10,15,5", "14,21,7"]);
    assert!(!plan.contains("NestedLoop"), "T and U are not paired: {plan}");
    let ordered = "SELECT T.K, U.W FROM T, U, S WHERE T.K = S.K AND U.K = S.K ORDER BY 2 DESC";
    let plan = s.physical_plan(ordered, &Params::new()).unwrap();
    // The first join, the innermost, reads U first.
    let lines: Vec<&str> = plan.lines().collect();
    let innermost = lines.iter().rposition(|l| l.contains("HashJoin")).unwrap();
    assert!(lines[innermost + 1].contains("Scan J.U"), "U is read first: {plan}");
    assert_eq!(rows(&s, ordered), Ok(vec!["7,21".into(), "5,15".into()]));
}

/// Verifies: [DESIGN] RULES.md D35. The join order of a product is the
/// same whichever of its tables have statistics, so it does not change as
/// the background job reaches them. Regression test (R-TEST-7). A bound
/// since taken back (RULES.md D1157) took a column no statistics counted
/// to those of the columns its class equates. With T counted alone, its
/// sketch a little under T's 300 values lowered U's to it, and T, not U,
/// was read first. A test run's plan then hung on the moment the job
/// reached T.
#[test]
fn a_join_order_is_the_same_whichever_tables_are_counted() {
    let sql = "SELECT T.K, U.W FROM T, U, S WHERE T.K = S.K AND U.K = S.K ORDER BY 2 DESC";
    let order = |counted: &[&str]| {
        let db = large_and_small();
        for t in counted {
            db.analyze(&format!("J.{t}")).unwrap();
        }
        let plan = db.session("J").physical_plan(sql, &Params::new()).unwrap();
        plan.lines()
            .filter(|l| l.contains("Join") || l.contains("Scan J."))
            .map(|l| l.trim().split("  ").next().unwrap_or("").to_owned())
            .collect::<Vec<_>>()
    };
    let first = order(&[]);
    for counted in [&["T"][..], &["U"], &["S"], &["T", "U"], &["T", "S"], &["U", "S"], &["T", "U", "S"]] {
        assert_eq!(order(counted), first, "counted {counted:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1157, D35. Customers and suppliers joined
/// through their nations, whose key is declared NOT NULL by a PRIMARY KEY
/// or a UNIQUE, the columns no statistics count bounded by that key, are
/// joined in one order whichever of the three tables have statistics.
#[test]
fn a_join_order_through_a_declared_key_is_the_same_whichever_tables_are_counted() {
    let sql = "SELECT C.CK, S.SK FROM C, S, N WHERE C.NK = N.NK AND S.NK = N.NK";
    for declared in ["NOT NULL PRIMARY KEY", "NOT NULL UNIQUE"] {
        let order = |counted: &[&str]| {
            let db = nations(declared);
            for t in counted {
                db.analyze(&format!("K.{t}")).unwrap();
            }
            let plan = db.session("K").physical_plan(sql, &Params::new()).unwrap();
            plan.lines()
                .filter(|l| l.contains("Join") || l.contains("Scan K."))
                .map(|l| l.trim().split("  ").next().unwrap_or("").to_owned())
                .collect::<Vec<_>>()
        };
        let first = order(&[]);
        for counted in [&["C"][..], &["S"], &["N"], &["C", "S"], &["C", "N"], &["S", "N"], &["C", "S", "N"]] {
            assert_eq!(order(counted), first, "{declared}, counted {counted:?}");
        }
    }
}

/// Schema K. N holds 25 nations, its NK declared as `declared`. C holds
/// 1,500 customers and S 100 suppliers, each of one nation.
fn nations(declared: &str) -> Database {
    let db = Database::new();
    // Statistics only as a test gathers them, never by the background job.
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.schema(&format!(
        "CREATE SCHEMA AUTHORIZATION K
           CREATE TABLE N (NK INTEGER {declared})
           CREATE TABLE C (CK INTEGER NOT NULL, NK INTEGER NOT NULL)
           CREATE TABLE S (SK INTEGER NOT NULL, NK INTEGER NOT NULL)"
    ))
    .unwrap();
    let s = db.session("K");
    let rows = |n: i32| (0_i32..n).map(|i| format!("({i}, {})", i % 25_i32)).collect::<Vec<_>>().join(", ");
    s.run(&format!("INSERT INTO N VALUES {}", (0_i32..25_i32).map(|i| format!("({i})")).collect::<Vec<_>>().join(", "))).unwrap();
    s.run(&format!("INSERT INTO C VALUES {}", rows(1_500_i32))).unwrap();
    s.run(&format!("INSERT INTO S VALUES {}", rows(100_i32))).unwrap();
    s.commit().unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D35, `PREDICATE_TRANSITIVITY`. A comparison
/// of a column equated with another is made of the other too [X3.135-1986
/// §5.11 GR4], so U's index answers `T.K = 7` through `T.K = U.K`, and a
/// range on T restricts U; the rows are those of the nested loop.
#[test]
fn comparisons_carry_across_equalities() {
    let db = large_and_small();
    db.create_index("U_K", "J.U", &["K"], "btree").unwrap();
    let s = db.session("J");
    let (found, plan) = same_rows(
        &s,
        "SELECT T.V, U.W FROM T, U WHERE T.K = U.K AND T.K = 7",
        "SELECT T.V, U.W FROM T, U WHERE T.K + 0E0 - (U.K) = 0 AND T.K = 7",
    );
    assert_eq!(found, vec!["14,21"]);
    assert!(plan.contains("J.U using U_K") && plan.contains("U.K = 7"), "{plan}");
    let (found, plan) = same_rows(
        &s,
        "SELECT U.W FROM T, U WHERE U.K = T.K AND 298 <= T.K",
        "SELECT U.W FROM T, U WHERE U.K + 0E0 - (T.K) = 0 AND 298 <= T.K",
    );
    assert_eq!(found, vec!["894", "897"]);
    assert!(plan.contains("U.K >= 298"), "{plan}");
}

/// Schema J, with tables T and U of 300 rows, keys 0 to 299, and S of
/// three keys, two of them in T and U.
fn large_and_small() -> Database {
    let db = Database::new();
    // Statistics only as a test gathers them, never by the background job.
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION J
           CREATE TABLE T (K INTEGER NOT NULL, V INTEGER)
           CREATE TABLE U (K INTEGER NOT NULL, W INTEGER)
           CREATE TABLE S (K INTEGER NOT NULL)",
    )
    .unwrap();
    let s = db.session("J");
    for k in 0..300 {
        s.run(&format!("INSERT INTO T VALUES ({k}, {})", k * 2)).unwrap();
        s.run(&format!("INSERT INTO U VALUES ({k}, {})", k * 3)).unwrap();
    }
    for k in [5, 7, 400] {
        s.run(&format!("INSERT INTO S VALUES ({k})")).unwrap();
    }
    s.commit().unwrap();
    db
}

/// Schema J. BIG holds 40 rows, keys 0 to 7 repeated and 4 nulls, V its
/// row's number. SMALL holds 5 rows, key 1 twice, 3, 9 and a null.
fn built_operands() -> Database {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION J
           CREATE TABLE BIG (K INTEGER, V INTEGER)
           CREATE TABLE SMALL (K INTEGER, W INTEGER)",
    )
    .unwrap();
    let s = db.session("J");
    for k in 0..36 {
        s.run(&format!("INSERT INTO BIG VALUES ({}, {k})", k % 8)).unwrap();
    }
    for k in 36..40 {
        s.run(&format!("INSERT INTO BIG VALUES (NULL, {k})")).unwrap();
    }
    s.run("INSERT INTO SMALL VALUES (1, 10), (1, 11), (3, 30), (9, 90), (NULL, 0)").unwrap();
    s.commit().unwrap();
    db
}

/// The line of `plan` after its first that contains `operator`, which is
/// the first operand of that operator.
fn first_operand<'p>(plan: &'p str, operator: &str) -> &'p str {
    plan.lines().skip_while(|l| !l.contains(operator)).nth(1).unwrap_or_default()
}

/// Verifies: [DESIGN] RULES.md D35. A hash join builds the operand of
/// fewer estimated rows, whichever side of the product it is on, and
/// probes it with the other; the rows, with their nulls and repeated keys,
/// and their columns' order are the product's that the condition keeps
/// [X3.135-1986 §5.20 GR2b, §5.11 GR2], by batches and row by row alike.
#[test]
fn the_operand_of_fewer_rows_is_built() {
    let db = built_operands();
    let s = db.session("J");
    let cases = [
        ("SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K", "SELECT * FROM SMALL, BIG WHERE SMALL.K + 0E0 - (BIG.K) = 0", 15),
        ("SELECT * FROM BIG, SMALL WHERE BIG.K = SMALL.K", "SELECT * FROM BIG, SMALL WHERE BIG.K + 0E0 - (SMALL.K) = 0", 15),
        (
            "SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K AND SMALL.W < BIG.V",
            "SELECT * FROM SMALL, BIG WHERE SMALL.K + 0E0 - (BIG.K) = 0 AND SMALL.W < BIG.V",
            7,
        ),
    ];
    for (sql, nested, n) in cases {
        let (found, plan) = same_rows(&s, sql, nested);
        assert_eq!(found.len(), n, "{sql}: {found:?}");
        assert!(first_operand(&plan, "HashJoin").contains("SeqScan J.BIG"), "BIG probes SMALL built: {plan}");
        let (batched, rowwise) = both_ways(&s, sql);
        assert_eq!((batched, rowwise), (found.clone(), found), "{sql}");
    }
    assert_eq!(rows(&s, "SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K AND BIG.V = 9"), Ok(vec!["1,10,1,9".into(), "1,11,1,9".into()]));
}

/// Verifies: [DESIGN] RULES.md D35. A hash join whose left operand gives
/// the order an ORDER BY asks for keeps building its right, of more rows,
/// so the left's order is kept and no sort is needed.
#[test]
fn an_ordered_left_operand_is_not_built() {
    let db = large_and_small();
    db.create_index("T_K", "J.T", &["K"], "btree").unwrap();
    let s = db.session("J");
    s.run("CREATE TABLE W (K INTEGER NOT NULL, V INTEGER)").unwrap();
    for _ in 0..3 {
        s.run("INSERT INTO W SELECT K, V FROM T").unwrap();
    }
    s.commit().unwrap();
    let sql = "SELECT T.K, W.V FROM T, W WHERE T.K = W.K AND T.K > 290 ORDER BY T.K";
    let plan = s.physical_plan(sql, &Params::new()).unwrap();
    assert!(!plan.contains("Sort") && first_operand(&plan, "HashJoin").contains("J.T"), "{plan}");
    let found = rows(&s, sql).unwrap();
    assert_eq!((found.len(), found.first().map(String::as_str), found.last().map(String::as_str)), (27, Some("291,582"), Some("299,598")));
}

/// The codes `sql` fails with by batches and row by row.
fn codes(s: &Session, sql: &str) -> Vec<Code> {
    let mut found = Vec::new();
    for batches in ["ON", "OFF"] {
        exec(s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        found.push(code(s, sql));
    }
    exec(s, "SET EXECUTOR.BATCHES = 'ON'").unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D15, D35. A hash join builds the operand of
/// fewer rows though both operands can raise an error. Whatever the plan
/// (hash join or nested loop, by batches or row by row, the raising
/// conjuncts moved onto their operands or not) the statement raises an
/// error one of its conjuncts can raise. That is BIG's division by zero or
/// SMALL's subquery of more than one row. With one of them alone, of a
/// pair the keys match, it raises that one. BIG's rows of K 0 match no row
/// of SMALL, so a division by their K is inessential of every pair
/// [ISO/IEC 9075:1992 §3.3.4.4], and the join gives its rows by batches.
/// Row by row it may raise it, as an error of a row left out.
/// Regression test (R-TEST-7). The hash join kept building BIG, of more
/// rows, to raise its error first.
#[test]
fn operands_that_can_raise_raise_one_of_their_errors() {
    let db = built_operands();
    let s = db.session("J");
    let both = "SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K AND SMALL.W = (SELECT K FROM BIG) AND BIG.V / BIG.K > 0";
    let plan = s.physical_plan(both, &Params::new()).unwrap();
    assert!(first_operand(&plan, "HashJoin").contains("BIG"), "BIG probes SMALL built: {plan}");
    let nested = "SELECT * FROM SMALL, BIG WHERE SMALL.K + 0 = BIG.K AND SMALL.W = (SELECT K FROM BIG) AND BIG.V / BIG.K > 0";
    let product = "SELECT * FROM SMALL, BIG WHERE SMALL.W = (SELECT K FROM BIG) AND BIG.V / BIG.K > 0";
    for sql in [both, nested, product] {
        for c in codes(&s, sql) {
            assert!(matches!(c, Code::Data | Code::Cardinality), "{sql}: {c:?}");
        }
    }
    let alone = [
        ("SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K AND BIG.V / (BIG.K - 1) > 0", Code::Data),
        ("SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K AND SMALL.W = (SELECT K FROM BIG)", Code::Cardinality),
    ];
    for (sql, expected) in alone {
        assert_eq!(codes(&s, sql), vec![expected; 2], "{sql}");
    }
    // Row by row, BIG's own conjunct may be judged of its rows before they
    // are matched, and raise of one of K 0.
    let quotient = "SELECT * FROM SMALL, BIG WHERE SMALL.K = BIG.K AND BIG.V / BIG.K > 0";
    assert_eq!(rows(&s, quotient).map(|r| r.len()), Ok(15));
    exec(&s, "SET EXECUTOR.BATCHES = 'OFF'").unwrap();
    let by_row = rows(&s, quotient).map(|r| r.len());
    exec(&s, "SET EXECUTOR.BATCHES = 'ON'").unwrap();
    assert!(by_row == Ok(15) || by_row == Err(Code::Data), "{by_row:?}");
}

/// Verifies: [DESIGN] RULES.md D15, D35. Operands of a chain of products
/// that can each raise an error raise one of their errors in any join
/// order, the FROM clause's or the cheapest (PLANNER.REORDER_GAIN), found
/// greedily or by enumeration (PLANNER.JOIN_ENUMERATION, D300), each
/// operand read whole. The errors are T's division by zero and U's
/// subquery of more than one row. The two greedy orders differ.
#[test]
fn any_join_order_raises_one_of_the_errors() {
    let db = large_and_small();
    let s = db.session("J");
    let sql = "SELECT T.V, U.W, S.K FROM T, U, S WHERE T.K = S.K AND U.K = S.K AND T.V / (T.K - 5) >= 0 AND U.W = (SELECT K FROM S)";
    let mut plans = Vec::new();
    for enumeration in ["ADAPTIVE", "GREEDY"] {
        db.set_setting("PLANNER.JOIN_ENUMERATION", &Value::Char(enumeration.into())).unwrap();
        for gain in [0.0_f64, 0.999_f64] {
            db.set_setting("PLANNER.REORDER_GAIN", &Value::Approx(gain)).unwrap();
            plans.push(s.physical_plan(sql, &Params::new()).unwrap());
            for c in codes(&s, sql) {
                assert!(matches!(c, Code::Data | Code::Cardinality), "{enumeration}: {c:?}");
            }
        }
    }
    assert_ne!(plans.get(2), plans.get(3), "the greedy orders differ");
}

/// Verifies: [DESIGN] RULES.md D35. A RIGHT outer join is planned as the
/// LEFT one of its operands swapped, its left built, unless its left has
/// more rows, though an operand can raise an error or the join keeps a
/// conjunct that can (one over the preserved operand's columns alone, or
/// one over each operand's); the rows are the RIGHT join's [ISO/IEC
/// 9075:1992 §7.5 GR5], each row of the right no row of the left matches,
/// a null key's too, with nulls, by batches and row by row alike.
#[test]
fn a_right_join_is_the_left_join_swapped() {
    let db = built_operands();
    let s = db.session("J");
    let cases = [
        (
            "SELECT * FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K",
            "SELECT SMALL.*, BIG.* FROM BIG LEFT JOIN SMALL ON SMALL.K = BIG.K",
            45,
            true,
        ),
        (
            "SELECT * FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K AND SMALL.W < BIG.V",
            "SELECT SMALL.*, BIG.* FROM BIG LEFT JOIN SMALL ON SMALL.K = BIG.K AND SMALL.W < BIG.V",
            43,
            true,
        ),
        (
            "SELECT * FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K AND SMALL.W / 2 > 0",
            "SELECT SMALL.*, BIG.* FROM BIG LEFT JOIN SMALL ON SMALL.K = BIG.K AND SMALL.W / 2 > 0",
            45,
            true,
        ),
        (
            "SELECT * FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K AND BIG.V / 2 > 0",
            "SELECT SMALL.*, BIG.* FROM BIG LEFT JOIN SMALL ON SMALL.K = BIG.K AND BIG.V / 2 > 0",
            45,
            true,
        ),
        (
            "SELECT * FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K AND BIG.V / 2 > 0 AND SMALL.W / 2 > 5",
            "SELECT SMALL.*, BIG.* FROM BIG LEFT JOIN SMALL ON SMALL.K = BIG.K AND BIG.V / 2 > 0 AND SMALL.W / 2 > 5",
            40,
            true,
        ),
        (
            "SELECT * FROM BIG RIGHT JOIN SMALL ON SMALL.K = BIG.K",
            "SELECT BIG.*, SMALL.* FROM SMALL LEFT JOIN BIG ON SMALL.K = BIG.K",
            17,
            false,
        ),
        (
            "SELECT * FROM SMALL RIGHT JOIN (SELECT K, V / 2 FROM BIG) AS H (K, V) ON SMALL.K = H.K",
            "SELECT SMALL.*, H.* FROM (SELECT K, V / 2 FROM BIG) AS H (K, V) LEFT JOIN SMALL ON SMALL.K = H.K",
            45,
            true,
        ),
    ];
    for (sql, left, n, swapped) in cases {
        let found = sorted(&s, sql);
        assert_eq!((found.len(), &found), (n, &sorted(&s, left)), "{sql}");
        let plan = s.physical_plan(sql, &Params::new()).unwrap();
        assert_eq!((plan.contains("LeftOuterJoin"), plan.contains("RightOuterJoin")), (swapped, !swapped), "{sql}: {plan}");
        let (batched, rowwise) = both_ways(&s, sql);
        assert_eq!((batched, rowwise), (found.clone(), found), "{sql}");
    }
    assert!(sorted(&s, "SELECT * FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K").contains(&"NULL,NULL,NULL,36".to_owned()));
}

/// Verifies: [DESIGN] [ISO/IEC 9075:1992 §7.5 GR1c, §3.3.4.4]; RULES.md
/// D15, D35. A RIGHT outer join keeping an ON conjunct that can raise an
/// error, of its preserved operand's columns alone, planned as the LEFT
/// join of its operands swapped, raises its error of a row its keys
/// match, by batches and row by row. Of a row that matches nothing by its
/// keys the conjunct is inessential, so the join gives its rows, and it
/// raises none when the other operand is empty, as the RIGHT join does.
#[test]
fn a_swapped_right_join_raises_as_the_right_join() {
    let db = built_operands();
    let s = db.session("J");
    // BIG.V = 9 has the key 1, of SMALL's rows; BIG.V = 38 has a null key.
    let matched = "SELECT BIG.V FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K AND BIG.V / (BIG.V - 9) > -1";
    let sql = "SELECT BIG.V FROM SMALL RIGHT JOIN BIG ON SMALL.K = BIG.K AND BIG.V / (BIG.V - 38) > -1";
    let plan = s.physical_plan(sql, &Params::new()).unwrap();
    assert!(plan.contains("LeftOuterJoin") && !plan.contains("RightOuterJoin"), "{plan}");
    for batches in ["ON", "OFF"] {
        exec(&s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        assert_eq!(rows(&s, matched).err(), Some(Code::Data), "{batches}");
    }
    let (batched, by_row) = both_ways(&s, sql);
    assert!(batched.contains(&"38".to_owned()), "{batched:?}");
    assert_eq!(batched, by_row);
    s.run("DELETE FROM SMALL").unwrap();
    for batches in ["ON", "OFF"] {
        exec(&s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        assert_eq!(rows(&s, sql).map(|r| r.len()), Ok(40), "{batches}");
    }
}
