//! Indexes built in parallel, by morsels on the database's workers
//! (RULES.md D1520 to D1528). An index of each built-in method built on
//! several threads is the one built on one, and writers beside a build,
//! recovery, a global index of a partitioned table, a cancel and a small
//! work area each keep it so. The cases are `parallel_builds/cases.rs`.

mod beside;
pub(crate) mod cases;
mod mended;
mod rebuilt;
mod recovered;
mod stopped;

use cases::{Case, ROWS, cases};
use turborel::db::{Database, Session};
use turborel::diagnostics::Event;
use turborel::params::Params;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{Kept, rows};

/// The workers of a build in parallel.
const WORKERS: i128 = 4;
/// The rows of a morsel, so a table of `ROWS` is cut into many parts.
const MORSEL: i128 = 64;

/// `n` as a setting's value.
fn number(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// Sets `db`'s settings for a build on up to `degree` threads, of morsels
/// of `MORSEL` rows, whatever the table's size; its background work run
/// only when asked, and its functions called by SQL.
fn readied(db: &Database, degree: i128) {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("ON".into())).unwrap();
    for (name, value) in
        [("EXECUTOR.WORKERS", WORKERS), ("EXECUTOR.DEGREE", degree), ("EXECUTOR.MORSEL_ROWS", MORSEL), ("EXECUTOR.PARALLEL_MIN_ROWS", 0)]
    {
        db.set_setting(name, &number(value)).unwrap();
    }
}

/// A database in memory of `case`'s table, `ROWS` rows, its settings for a
/// build on up to `degree` threads, and the sink keeping its events.
pub(crate) fn filled(case: &Case, degree: i128) -> (Database, Kept) {
    let (db, kept) = (Database::new(), Kept::default());
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    readied(&db, degree);
    (case.define)(&db);
    let s = db.session("S");
    case.insert(&s, 0..ROWS);
    s.commit().unwrap();
    (db, kept)
}

/// Runs `case`'s statements making its index through `s`, committed.
fn create(case: &Case, s: &Session) {
    for sql in &case.create {
        s.run(sql).unwrap_or_else(|e| panic!("{}: {sql}: {e}", case.method));
        s.commit().unwrap();
    }
}

/// The workers and parts of each build of `case`'s indexes `kept` told of,
/// in the order of its indexes, as `Event::IndexBuilt` tells them.
fn builds(case: &Case, kept: &Kept) -> Vec<(u64, u64, u64)> {
    let events = kept.events();
    let found = |name: &str| {
        events.iter().rev().find_map(|e| {
            if let Event::IndexBuilt { index, workers, parts, entries } = e
                && index == name
            {
                return Some((*workers, *parts, *entries));
            }
            None
        })
    };
    case.indexes.iter().map(|name| found(name).unwrap_or_else(|| panic!("{}: no build of {name} told: {events:?}", case.method))).collect()
}

/// What `case`'s index answers through `s`: each query's rows, its plan
/// showing what the case says, unless `rows_too` is false, and the entries of
/// each index.
fn answers(case: &Case, (db, s): (&Database, &Session), rows_too: bool) -> Vec<String> {
    let mut out = Vec::new();
    for (sql, shown) in case.queries.iter().filter(|_| rows_too) {
        let plan = s.explain(sql, &Params::new()).unwrap_or_else(|e| panic!("{}: {sql}: {e}", case.method));
        assert!(plan.contains(shown.as_str()), "{}: {sql} shows no {shown}: {plan}", case.method);
        let found = rows(s, sql).unwrap_or_else(|e| panic!("{}: {sql}: {e:?}", case.method));
        assert!(!found.is_empty(), "{}: {sql} finds rows", case.method);
        out.push(format!("{sql}: {found:?}"));
    }
    s.commit().unwrap();
    for name in case.indexes {
        out.push(format!("{name}: {:?}", db.index_entries(name).map_err(|e| e.code)));
    }
    out
}

/// Everything each of `case`'s indexes holds in `db`, each line marked
/// with its index, each structure found sound and holding entries.
fn held(case: &Case, db: &Database) -> Vec<String> {
    let mut out = Vec::new();
    for name in case.indexes {
        let contents = db.index_contents(name).unwrap_or_else(|e| panic!("{}: {name}: {e}", case.method));
        assert_eq!(contents.broken, Vec::<String>::new(), "{}: {name} is sound", case.method);
        assert!(!contents.entries.is_empty(), "{}: {name} holds entries", case.method);
        out.extend(contents.entries.into_iter().map(|e| format!("{name} {e}")));
    }
    out
}

/// Asserts that `one` and `many`, what `case`'s indexes hold built on one
/// thread and on many, are the same lines, naming the first apart.
fn alike(case: &Case, one: &[String], many: &[String]) {
    let apart = one.iter().zip(many).position(|(a, b)| a != b);
    let shown = apart.map(|at| (&one[at], &many[at]));
    assert!(apart.is_none() && one.len() == many.len(), "{}: {} lines and {}, first apart {shown:?}", case.method, one.len(), many.len());
}

/// \[DESIGN\] How far the mean recall of an approximate index built on many
/// threads may fall below the one built on one. It is one row of the 50
/// that the five nearest queries of a vector case ask for, 0.02.
const RECALL_FALL: f64 = 0.02;

/// The mean recall through `s` of `case`'s approximate queries, of each the
/// share of the rows the same query asked exactly gives that it gives.
fn recall(case: &Case, s: &Session) -> f64 {
    let asked: Vec<&String> = case.queries.iter().map(|(sql, _)| sql).filter(|sql| sql.contains("APPROX ")).collect();
    let mut sum = 0.0;
    for sql in &asked {
        let (approximate, exact) = (rows(s, sql).unwrap(), rows(s, &sql.replace("APPROX ", "")).unwrap());
        let found = approximate.iter().filter(|row| exact.contains(row)).count();
        sum += f64::from(u32::try_from(found).unwrap()) / f64::from(u32::try_from(exact.len().max(1)).unwrap());
    }
    s.commit().unwrap();
    sum / f64::from(u32::try_from(asked.len().max(1)).unwrap())
}

/// Verifies: [DESIGN] RULES.md D1520, D1521, D1525, D1526, D1528, D1529. An
/// index of each built-in method, CREATE INDEX building it on four threads
/// over many parts, answers each of its queries with the rows, in their
/// order, that the index built on one thread gives, approximate nearest
/// rows among them, and holds as many entries. It holds what the one built
/// on one holds. An exact method's every record or entry is the same, and
/// an approximate one's every row and vector is, its structure's own
/// invariants hold, and its recall is no lower but by `RECALL_FALL`. Each
/// build is told as an event naming its threads and parts, four over many
/// parts, and one.
#[test]
fn each_method_builds_on_many_threads_the_index_it_builds_on_one() {
    for case in cases() {
        let (alone, alone_kept) = filled(&case, 1);
        let (many, many_kept) = filled(&case, WORKERS);
        let (one, four) = (alone.session("S"), many.session("S"));
        create(&case, &one);
        create(&case, &four);
        for (built, (workers, parts, entries)) in case.indexes.iter().zip(builds(&case, &alone_kept)) {
            assert_eq!(workers, 1, "{}: {built} on one thread", case.method);
            assert!(parts > 1 && entries > 0, "{}: {built} of {parts} parts, {entries} entries", case.method);
        }
        for (built, (workers, parts, _)) in case.indexes.iter().zip(builds(&case, &many_kept)) {
            assert_eq!(workers, u64::try_from(WORKERS).unwrap().min(parts), "{}: {built} on four threads", case.method);
        }
        assert_eq!(answers(&case, (&alone, &one), true), answers(&case, (&many, &four), true), "{}", case.method);
        alike(&case, &held(&case, &alone), &held(&case, &many));
        if !case.exact {
            let (by_one, by_many) = (recall(&case, &one), recall(&case, &four));
            assert!(by_many >= by_one - RECALL_FALL, "{}: recall {by_many} on four threads, {by_one} on one", case.method);
        }
    }
}
