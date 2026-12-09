//! A query reading through an index of each method spreads its parts over
//! the members of its replica group, each member cutting its own copy of
//! the index where the asking node cut its own (RULES.md D1508, D1570).
//! Each method's cases are in a file of their own, and each compares the
//! rows a query gives read on one node with those it gives spread over the
//! two other members, on the primary and on a backup.

mod btree;
mod diskann;
mod fulltext;
mod graph;
mod hash;
mod hnsw;
mod hybrid;
mod ivf;
mod json;
mod rtree;
mod sparse;
mod walked;
mod xml;

use turborel::db::Database;
use turborel::error::{Code, SqlError};
use turborel::value::{Decimal, Value};
use turborel_test_support::database::rows;

use super::group::Group;
use super::{analyzed, ordered, reader, shown, spread};
use crate::replication::eventually;

/// A vector of `dims` dimensions of FLOAT32 of row `k`, near one of 12
/// centres.
fn dense(k: u32, dims: u32) -> String {
    let parts: Vec<String> = (0..dims).map(|d| format!("{}", (k % 12) * 10 + (k * 7 + d * 3) % 9)).collect();
    format!("TO_VECTOR('[{}]', {dims}, 'FLOAT32')", parts.join(","))
}

/// What a case of a method makes and asks. `tables` is the schema
/// statement of user Y's tables, `filled` the statements Y runs to fill
/// them and make their indexes, each index made once the rows before it
/// are committed, `counted` a query of the rows every member
/// must hold before the queries are asked, and `queries` the queries each
/// read through an index of the method. Each query filters its index's
/// rows further, as a part whose members give back every row they read
/// gains nothing and is not spread (RULES.md D1518). Its filter raises no
/// error, as a conjunct that may raise one is checked of every row and
/// keeps the table's scan.
pub(crate) struct Case<'a> {
    /// The name of the replica group, unique among the tests.
    pub(crate) name: &'a str,
    /// The schema statement making the tables.
    pub(crate) tables: &'a str,
    /// The statements filling them and making their indexes.
    pub(crate) filled: Vec<String>,
    /// A query every member must answer as the primary does first. It
    /// changes with each statement of `filled` that changes rows, so a
    /// member answering it so holds every row as the primary does.
    pub(crate) counted: &'a str,
    /// The queries compared, each reading through the method's index.
    pub(crate) queries: &'a [&'a str],
    /// What EXPLAIN of each query shows of its index's cut.
    pub(crate) cut: &'a str,
}

/// What a case asks beyond its tables and queries.
#[derive(Default)]
pub(crate) struct Extra<'a> {
    /// The settings the primary's database takes, and through its log
    /// every member's, before the tables are made, each a name and a
    /// number.
    pub(crate) members: &'a [(&'a str, i128)],
    /// The weights the primary's database takes so, each a name and a
    /// number not exact.
    pub(crate) weights: &'a [(&'a str, f64)],
    /// The statements each reading session runs before its queries.
    pub(crate) sessions: &'a [&'a str],
    /// The index whose stamps, its graph's sequence and fingerprint, every
    /// member must hold alike before the queries are asked.
    pub(crate) stamped: Option<&'a str>,
}

/// Makes `case`'s owner and tables on the primary of `group`, fills them,
/// and waits for every member to hold them. A try a view change cut short
/// is dropped first, so the next starts over.
fn made(group: &Group, case: &Case<'_>) {
    group.on_primary(|db: &Database| {
        if db.owner()?.is_none() {
            db.create_user("OWNER", b"x")?;
            db.set_owner("OWNER")?;
        }
        Group::begun(db).map_err(|code| SqlError::new(code, "dropping schema Y".to_owned()))?;
        db.schema(case.tables).map_err(|e| named(e, case.tables))?;
        let s = db.session("Y");
        for sql in &case.filled {
            // An index is made outside a transaction, after the rows.
            if sql.starts_with("CREATE") {
                s.commit()?;
            }
            s.run(sql).map_err(|e| named(e, sql))?;
        }
        s.commit()
    });
    // A database opened again refuses the sessions begun before it (RULES.md
    // D1413), so each look takes a session of its own.
    let mut expected = Err(Code::Connection);
    assert!(eventually(|| {
        expected = rows(&group.nodes[group.primary()].db.session("Y"), case.counted);
        expected.is_ok()
    }));
    for node in &group.nodes {
        assert!(group.applied(|| rows(&node.db.session("Y"), case.counted) == expected), "{}: {:?}", case.name, node.kept.all());
    }
}

/// `e`, its message naming `sql`, the statement that raised it.
fn named(e: SqlError, sql: &str) -> SqlError {
    let shown: String = sql.chars().take(120).collect();
    SqlError { msg: format!("{} in {shown}", e.msg), ..e }
}

/// Asserts that each of `case`'s queries gives the same rows read on one
/// node and spread over the two other members, on the primary and on a
/// backup, that EXPLAIN shows its index's cut and EXPLAIN ANALYZE that
/// members gave morsels.
pub(crate) fn compared(case: &Case<'_>) {
    compared_in(case, &[]);
}

/// As `compared`, each reading session having run `settings` first, which
/// the members' own sessions have not.
pub(crate) fn compared_in(case: &Case<'_>, settings: &[&str]) {
    compared_with(case, &Extra { sessions: settings, ..Extra::default() }).stop_all();
}

/// As `compared`, `extra` asked too, the group kept for more.
pub(crate) fn compared_with(case: &Case<'_>, extra: &Extra<'_>) -> Group {
    let group = Group::new(case.name, 3);
    // The primary's settings reach the other members through the log,
    // before the rows and the indexes do.
    group.on_primary(|db: &Database| {
        extra
            .members
            .iter()
            .try_for_each(|(name, value)| db.set_setting(name, &Value::Exact(Decimal::new(*value, 0))).map_err(|e| e.code))?;
        extra.weights.iter().try_for_each(|(name, value)| db.set_setting(name, &Value::Approx(*value)).map_err(|e| e.code))
    });
    made(&group, case);
    // Each member takes the index from the log after its rows, so each is
    // waited for until its graph is the primary's.
    if let Some(index) = extra.stamped {
        let at_primary = group.nodes[group.primary()].db.index_stamp(index).unwrap();
        assert!(at_primary.1.is_some(), "{}: the primary's graph has a fingerprint", case.name);
        for node in &group.nodes {
            assert!(group.applied(|| node.db.index_stamp(index).is_ok()), "{}: every member holds {index}", case.name);
            let same = group.applied(|| node.db.index_stamp(index).ok() == Some(at_primary));
            assert!(same, "{}: the members' graphs are alike: {:?} {at_primary:?}", case.name, node.db.index_stamp(index));
        }
    }
    let primary = group.primary();
    for at in [primary, (primary + 1) % 3] {
        let db = &group.nodes[at].db;
        let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
        for set in extra.sessions {
            alone.run(set).unwrap();
            spread_out.run(set).unwrap();
        }
        for sql in case.queries {
            let expected = ordered(&alone, sql);
            assert!(!expected.is_empty(), "{}: {sql} finds rows", case.name);
            // The statistics the planner reads are kept as the rows and
            // the index's entries come, so the plan is looked at until it
            // reads through the index.
            let planned = || shown(&spread_out, &format!("EXPLAIN {sql}")).unwrap();
            let cut = |plan: &str| plan.contains(case.cut) && plan.contains("spread over up to 2 members");
            assert!(eventually(|| cut(&planned())), "{} node {at}: {sql}:\n{}", case.name, planned());
            assert!(eventually(|| spread(&spread_out, sql)), "{} node {at} spreads {sql}:\n{}", case.name, analyzed(&spread_out, sql));
            assert_eq!(ordered(&spread_out, sql), expected, "{} node {at}: {sql}", case.name);
            drop((alone.rollback(), spread_out.rollback()));
        }
    }
    group
}

/// Verifies: [DESIGN] repro only. The primary cut off a delay into the
/// setup, and the time until another serves.
#[test]
fn repro_cut_during_setup() {
    let delay: u64 = std::env::var("REPRO_DELAY_MS").map_or(3000, |v| v.parse().unwrap());
    let dims = 128;
    let filled: Vec<String> = (0..3000_u32)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250).map(|k| format!("({k}, {}, {})", dense(k, dims), k % 3)).collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX TV ON T (V) USING diskann WITH (DISKANN.METRIC = EUCLIDEAN, DISKANN.SEARCH_LIST = 40)".to_owned()])
        .collect();
    let tables = format!("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VECTOR({dims}, FLOAT32), C INTEGER)");
    let case = Case { name: "repro-cut", tables: &tables, filled, counted: "SELECT COUNT(*), SUM(C) FROM T", queries: &[], cut: "" };
    let group = Group::new("repro-cut", 3);
    group.on_primary(|db: &Database| db.set_setting("EXECUTOR.DEGREE", &Value::Exact(Decimal::new(1, 0))).map_err(|e| e.code));
    let first = group.primary();
    let began = std::time::Instant::now();
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            if std::env::var_os("REPRO_ON_STAMP").is_some() {
                let backup = (first + 1) % 3;
                while group.nodes[backup].db.index_stamp("TV").is_err() && !done.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                eprintln!("REPRO stamp seen on {backup}: {:?}", group.nodes[backup].db.index_stamp("TV"));
            } else {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            group.cut(first, true);
            let cut_at = std::time::Instant::now();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            group.cut(first, false);
            let mut said = std::time::Instant::now();
            loop {
                if let Some(at) = group.nodes.iter().enumerate().position(|(i, n)| i != first && n.serves()) {
                    eprintln!("REPRO delay {delay} ms: member {at} serves {:?} after the cut", cut_at.elapsed());
                    break;
                }
                if said.elapsed() > std::time::Duration::from_secs(5) {
                    eprintln!("REPRO delay {delay} ms: {:?} after the cut: {:?}", cut_at.elapsed(), group.nodes.iter().map(|n| n.standing()).collect::<Vec<_>>());
                    said = std::time::Instant::now();
                }
                if done.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("REPRO delay {delay} ms: no other serves; setup done {:?} after the cut", cut_at.elapsed());
                    break;
                }
                if cut_at.elapsed() > std::time::Duration::from_secs(600) {
                    eprintln!("REPRO STUCK delay {delay}");
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
        made(&group, &case);
        done.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    eprintln!("REPRO delay {delay} ms: setup done {:?}", began.elapsed());
}

/// Verifies: [DESIGN] repro only. How long each member takes to hold the
/// setup and the index after the primary wrote them.
#[test]
fn repro_apply_time() {
    let dims = 128;
    let mut filled: Vec<String> = (0..3000_u32)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250).map(|k| format!("({k}, {}, {})", dense(k, dims), k % 3)).collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .collect();
    filled.push("CREATE INDEX TV ON T (V) USING diskann WITH (DISKANN.METRIC = EUCLIDEAN, DISKANN.SEARCH_LIST = 40)".to_owned());
    let tables = format!("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VECTOR({dims}, FLOAT32), C INTEGER)");
    let case = Case { name: "repro-apply", tables: &tables, filled, counted: "SELECT COUNT(*), SUM(C) FROM T", queries: &[], cut: "" };
    let group = Group::new("repro-apply", 3);
    group.on_primary(|db: &Database| db.set_setting("EXECUTOR.DEGREE", &Value::Exact(Decimal::new(1, 0))).map_err(|e| e.code));
    let before = *group.wrote.lock().unwrap();
    let t0 = std::time::Instant::now();
    made(&group, &case);
    let rows_held = t0.elapsed();
    let wrote = group.wrote.lock().unwrap().saturating_sub(before);
    let primary = group.primary();
    let at_primary = group.nodes[primary].db.index_stamp("TV").unwrap();
    let mut times = Vec::new();
    for (i, node) in group.nodes.iter().enumerate() {
        let mut ok = false;
        for _ in 0..30_000 {
            if node.db.index_stamp("TV").ok() == Some(at_primary) {
                ok = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        times.push((i, ok, t0.elapsed()));
    }
    eprintln!("REPRO apply: primary {primary} work {wrote:?}, every member holds the rows {rows_held:?} after the work began, index alike at {times:?}");
    group.stop_all();
}
