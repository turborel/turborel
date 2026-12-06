//! \[DESIGN\] SUM, AVG and COUNT of a column of a table of the column
//! store answered by its groups' sums (RULES.md D4020). Over tables made
//! at random by inserts, deletions and updates, nulls, decimals and
//! numbers at the ends of their types among them, each answer is the one
//! a scan row by row gives and the one the row store gives, to the session
//! that made the changes and to another of an older snapshot. A group
//! whose sum passes what 128 bits hold is read, a SUM that could raise is
//! left to the scan, and EXPLAIN notes what the sums answer.

use turborel::db::{Database, Session};
use turborel::error::Code;
use turborel::params::Params;
use turborel::threads::JobPolicy;

use crate::common::{Rng, both_ways, exec, rows};

/// Set functions the groups' sums answer, with MIN, MAX and COUNT(*)
/// among them, and the huge column asked for, whose groups' sums may not
/// be known.
const SUMMED: &str = "SELECT SUM(K), AVG(K), COUNT(K), SUM(S), AVG(S), SUM(B), AVG(B), SUM(M), AVG(M), COUNT(M), MIN(M), MAX(B), \
                      COUNT(*), COUNT(H), MAX(H) FROM {t}";
/// SUMs of a value and a constant, which are SUM(K) and COUNT(K) once
/// shared (RULES.md D1216), and so answered by the sums too.
const SHIFTED: &str = "SELECT SUM(K + 1), SUM(K + 2), SUM(K - 3), SUM(5 - K), SUM(M + 1) FROM {t}";
/// The most and least of BIGINT, of eighteen digits, and the greatest
/// NUMERIC(38) value whose double 128 bits still hold, so a group of two
/// of them knows no sum.
const EDGES: [&str; 3] = ["999999999999999999", "-999999999999999999", "60000000000000000000000000000000000000"];

/// One row in so many holds the greatest NUMERIC(38) value of `EDGES`, so
/// some groups hold none or one of them and know their sum, and others
/// hold more and do not.
const HUGE_ONE_IN: usize = 1500;

/// Tables R, of the row store, and C, of the column store in groups of
/// 2048, of schema A, alike and empty.
fn tables(db: &Database) -> Session {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE R (K INTEGER, S SMALLINT, B BIGINT, M DECIMAL(9, 2), H DECIMAL(38), F DOUBLE PRECISION)
           CREATE TABLE C (K INTEGER, S SMALLINT, B BIGINT, M DECIMAL(9, 2), H DECIMAL(38), F DOUBLE PRECISION)
             USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)",
    )
    .unwrap();
    db.session("A")
}

/// A value of a column, null one time in `nulls`, else `value`.
fn or_null(rng: &mut Rng, nulls: usize, value: String) -> String {
    if rng.below(nulls) == 0 { "NULL".to_owned() } else { value }
}

/// A row of R and C at random, as SQL text.
fn random_row(rng: &mut Rng) -> String {
    let key = i64::try_from(rng.below(2_000_001)).unwrap() - 1_000_000;
    let small = i64::try_from(rng.below(60_001)).unwrap() - 30_000;
    let big = if rng.chance(3) { EDGES[rng.below(2)].to_owned() } else { (key * 1_000_003).to_string() };
    let money = format!("{}.{:02}", i64::try_from(rng.below(2_000_000)).unwrap() - 1_000_000, rng.below(100));
    let huge = if rng.below(HUGE_ONE_IN) == 0 { EDGES[2].to_owned() } else { rng.number() };
    let float = format!("{}.5", rng.number());
    let values =
        [or_null(rng, 9, key.to_string()), or_null(rng, 7, small.to_string()), or_null(rng, 11, big), or_null(rng, 5, money), huge, float];
    format!("({})", values.join(", "))
}

/// Runs `sql`, of `{t}`, on R and on C as `s`.
fn both(s: &Session, sql: &str) {
    for table in ["R", "C"] {
        exec(s, &sql.replace("{t}", table)).unwrap();
    }
}

/// Asserts that `s` reads of C, by batch and row by row, what it reads of
/// R, of `query`, and gives what C's batches answer.
fn alike(s: &Session, query: &str, why: &str) -> Vec<String> {
    let of_rows = rows(s, &query.replace("{t}", "R")).unwrap();
    let (batched, row) = both_ways(s, &query.replace("{t}", "C"));
    assert_eq!(batched, of_rows, "{why}: {query}");
    assert_eq!(batched, row, "{why}: {query}");
    batched
}

/// One change of R and C alike at random, by `s`: rows inserted, deleted
/// or updated.
fn change(rng: &mut Rng, s: &Session) {
    match rng.below(4) {
        0 | 1 => {
            let values: Vec<String> = (0..=rng.below(1500)).map(|_| random_row(rng)).collect();
            both(s, &format!("INSERT INTO {{t}} VALUES {}", values.join(", ")));
        }
        2 => both(s, &format!("DELETE FROM {{t}} WHERE MOD(K, {}) = {}", 7 + rng.below(40), rng.below(7))),
        _ => {
            let set = rng.pick(&["M = M + 1", "K = NULL", "S = -S", "B = 0", "H = 1", "M = NULL"]);
            both(s, &format!("UPDATE {{t}} SET {set} WHERE MOD(K, {}) = {}", 7 + rng.below(40), rng.below(7)));
        }
    }
}

/// Verifies: [X3.135-1986 §5.8 GR1, GR4] [ISO/IEC 9075:1992 §6.5 GR2b]
/// [DESIGN] RULES.md D4020, D1181, D1216, D29. Over tables made at random
/// by rounds of inserts, deletions and updates, frozen into groups between
/// rounds, SUM, AVG and COUNT of integers of each width and of decimals,
/// shared sums of a value and a constant among them, give of the column
/// store by its groups' sums what a scan row by row and the row store
/// give. They do so to the session whose changes are not yet committed,
/// and to another at REPEATABLE READ, whose snapshot was taken before
/// them, which still sees what it saw, and once they are committed, to a
/// third. Last, rows enough for groups no entry shadows are frozen, and
/// read by their sums alone. A group of the greatest NUMERIC(38) values,
/// whose sum passes 128 bits, is read.
#[test]
fn sums_by_summaries_are_the_scans_over_random_tables() {
    let db = Database::new();
    let a = tables(&db);
    let mut rng = Rng::new(4020);
    for round in 0..10 {
        let older = db.session("A");
        exec(&older, "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").unwrap();
        let seen = alike(&older, SUMMED, "an older snapshot");
        for _ in 0..=rng.below(3) {
            change(&mut rng, &a);
        }
        alike(&a, SUMMED, &format!("round {round}, its own changes"));
        alike(&a, SHIFTED, &format!("round {round}, shared sums"));
        assert_eq!(alike(&older, SUMMED, "the older snapshot, the changes not committed"), seen, "round {round}");
        a.commit().unwrap();
        if rng.chance(70) {
            db.maintain().unwrap();
        }
        assert_eq!(alike(&older, SUMMED, "the older snapshot, the changes committed"), seen, "round {round}");
        exec(&older, "ROLLBACK").unwrap();
        db.maintain().unwrap();
        alike(&db.session("A"), SUMMED, &format!("round {round}, committed"));
    }
    let fresh: Vec<String> = (0..5000).map(|_| random_row(&mut rng)).collect();
    both(&a, &format!("INSERT INTO {{t}} VALUES {}", fresh.join(", ")));
    a.commit().unwrap();
    db.maintain().unwrap();
    alike(&db.session("A"), SUMMED, "groups no entry shadows");
    alike(&db.session("A"), SHIFTED, "groups no entry shadows, shared sums");
    for query in [SUMMED, SHIFTED] {
        let explained = a.explain(&query.replace("{t}", "C"), &Params::new()).unwrap();
        assert!(explained.contains("-- summarized by storage: A.C"), "{explained}");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §6.5 GR2b iv] [DESIGN] RULES.md D4020,
/// D1060, D15, [X3.135-1986 §5.8 GR4c]. A SUM of BIGINT, whose declared
/// type keeps every sum within 38 digits, is answered by the sums and
/// raises nothing, groups of the most and least BIGINT values among them.
/// SUM and AVG of a column of nulls alone are null, and its COUNT zero. A SUM of NUMERIC(38), which
/// could pass what 128 bits hold on the way, is left to the scan, and
/// raises as the scan does, SQLCODE -900 of sums past 128 bits.
#[test]
fn a_sum_that_could_raise_is_left_to_the_scan() {
    let db = Database::new();
    let a = tables(&db);
    for (b, h) in [(EDGES[0], EDGES[2]), (EDGES[1], "1"), (EDGES[0], EDGES[2])] {
        let values: Vec<String> = (0..2048).map(|k| format!("({k}, NULL, {b}, 1.25, {h}, 0.5)")).collect();
        both(&a, &format!("INSERT INTO {{t}} VALUES {}", values.join(", ")));
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    let plan = |sql: &str| a.explain(&sql.replace("{t}", "C"), &Params::new()).unwrap();
    assert!(plan("SELECT SUM(B), AVG(B), COUNT(H) FROM {t}").contains("-- summarized by storage: A.C"));
    alike(&a, "SELECT SUM(B), AVG(B), COUNT(H), MAX(H) FROM {t}", "the most and least BIGINT");
    let none = "SELECT SUM(S), AVG(S), COUNT(S), COUNT(*) FROM {t}";
    assert!(plan(none).contains("-- summarized by storage: A.C"));
    assert_eq!(alike(&a, none, "a column of nulls alone"), vec!["NULL,NULL,0,6144".to_owned()]);
    for left in ["SELECT SUM(H) FROM {t}", "SELECT SUM(F), AVG(F) FROM {t}", "SELECT AVG(H) FROM {t}"] {
        assert!(!plan(left).contains("summarized by storage"), "{left}");
    }
    let raised = |t: &str| rows(&a, &format!("SELECT SUM(H) FROM {t}")).unwrap_err();
    assert_eq!((raised("C"), raised("R")), (Code::Unsupported, Code::Unsupported));
    alike(&a, "SELECT SUM(F), AVG(F) FROM {t}", "approximate numbers, by the scan");
}
