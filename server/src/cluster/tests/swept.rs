//! Transactions over ranges through faults, in the simulator (RULES.md
//! D3113, D3776, D3777, D3788, D4231). Three log groups, a page node and
//! three compute nodes hold one spanning database, its registers and lists
//! split over the three ranges by key. The history workloads, list append,
//! a bank and registers, run as SQL sessions on nodes the seed draws, so
//! most transactions have branches on other ranges. Meanwhile the seed
//! kills coordinators at each point of their commits, kills nodes as their
//! branches answer PREPARED, cuts range links as messages and answers
//! cross them, and hands the log groups' primacy over through crashes
//! and partitions. Each node killed is started again, as a writer is.
//!
//! Once the faults stop, every range settles with no branch prepared, and
//! the checks follow. The history shows nothing SERIALIZABLE excludes.
//! Every transaction whose commit was answered holds every write it made
//! on every range, every one rolled back holds none, and every one in
//! doubt holds all or none. The bank's audits and its final reads find
//! its total. TURBOREL_SPAN_SEEDS gives the seeds of the sweep, as a count
//! from 0 or a range `from..to`, and the regular run takes a few.

mod cluster;
mod links;
mod store;
mod world;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::span::{Bounds, Interval, Point};
use turborel::value::{Decimal, Value};
use turborel_test_support::database::rows;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{History, Level, Op, Outcome, check, run};

use cluster::{Cluster, Counts, Faults};
use store::{LIST_TEXT, Swept};
use world::RANGES;

/// The seeds run unless TURBOREL_SPAN_SEEDS says.
const SEEDS: std::ops::Range<u64> = 0..2;
/// The transactions of a run of the sweep, besides the final reads.
const TXNS: u64 = 80;
/// The sessions running transactions at once.
const SESSIONS: u64 = 4;
/// The keys of each workload, two on each range.
const KEYS: u64 = 6;
/// The keys ranges 2 and 3 begin at, so each range holds two.
const CUTS: [i128; 2] = [2, 4];
/// The faults of the sweep, per mille of messages and answers cut, of a
/// coordinator's points it is killed at, and of branches whose node is
/// killed as they answer PREPARED.
const SWEPT: Faults = Faults { cut: 3, coordinator: 15, participant: 10, at: None };

/// Whether schema APP is made.
const SCHEMA_MADE: &str = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'APP'";

/// The workloads, each over `KEYS` keys.
fn workloads() -> [Workload; 3] {
    [Workload::ListAppend { keys: KEYS }, Workload::Bank { accounts: KEYS, each: 100 }, Workload::Register { keys: KEYS }]
}

/// APP's table `name`.
fn table(name: &str) -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: name.into() }
}

/// The bounds of three ranges split at the keys `cuts`, range 1 lowest.
fn chain([first, second]: [Vec<u8>; 2]) -> Vec<Bounds> {
    vec![
        Bounds::serving(1, Interval { low: Vec::new(), high: Some(first.clone()) }, (0, 2)),
        Bounds::serving(2, Interval { low: first, high: Some(second.clone()) }, (1, 3)),
        Bounds::serving(3, Interval { low: second, high: None }, (2, 0)),
    ]
}

/// Whether `sql`'s first row is `expected` in a new session of `db`.
fn reads(db: &Database, sql: &str, expected: &str) -> bool {
    rows(&db.session("APP"), sql).is_ok_and(|r| r.first().is_some_and(|v| v == expected))
}

/// Runs `sql` in a transaction of range 1's node, committed, or tells
/// why not in `last`.
fn committed(cluster: &Cluster, sql: &[String], last: &mut String) -> bool {
    let Some(node) = cluster.node(1) else {
        "range 1 has no node up".clone_into(last);
        return false;
    };
    let s = node.db.session("APP");
    let done = sql.iter().try_for_each(|q| s.run(q).map(drop)).and_then(|()| s.commit());
    drop(s.rollback());
    if let Err(e) = &done {
        let told = format!("{:?} {}", e.code, e.msg);
        if !last.contains(&told) {
            last.push_str(&told);
            last.push_str("; ");
        }
    }
    done.is_ok()
}

/// What each range's node does with a row of its own of R and of L, for
/// a check that fails.
fn probed(cluster: &Cluster) -> String {
    let mut told = Vec::new();
    for (range, key) in RANGES.iter().zip([0, CUTS[0], CUTS[1]]) {
        let Some(node) = cluster.node(*range) else { continue };
        for sql in [format!("INSERT INTO R VALUES ({key}, NULL, 0)"), format!("INSERT INTO L VALUES ({key}, '')")] {
            let s = node.db.session("APP");
            let done = s.run(&sql).map(drop);
            drop(s.rollback());
            told.push(format!("range {range} {sql} {:?}\n", done.err().map(|e| e.msg)));
        }
    }
    told.concat() + &cluster.describe()
}

/// Makes the spanning database of `workload` on `cluster`, a node on each
/// range, schema APP on each, the chain of their bounds, R and L made
/// over it from range 1, the bounds then split at the workload's keys,
/// and its keys' rows written. Each step under the log groups' faults is
/// asked again until it is made or found made.
fn made(cluster: &Cluster, workload: &Workload) {
    for range in RANGES {
        assert!(cluster.eventually(|| cluster.replayed(range)), "the page node opens range {range}");
        let node = cluster.start(range);
        let schema = || node.db.schema("CREATE SCHEMA AUTHORIZATION APP").is_ok() || reads(&node.db, SCHEMA_MADE, "1");
        assert!(cluster.eventually(schema), "range {range} makes schema APP");
    }
    cluster.bound(chain([(1_u64 << 40_u32).to_be_bytes().to_vec(), (2_u64 << 40_u32).to_be_bytes().to_vec()]));
    let tables = [
        ("R", "CREATE TABLE R (K BIGINT NOT NULL PRIMARY KEY, V BIGINT, A BIGINT NOT NULL)".to_string()),
        ("L", format!("CREATE TABLE L (K BIGINT NOT NULL PRIMARY KEY, V VARCHAR({LIST_TEXT}) NOT NULL)")),
    ];
    for (name, sql) in tables {
        let everywhere = || RANGES.iter().all(|r| cluster.node(*r).is_some_and(|n| n.db.span_tag(&table(name)).is_ok_and(|t| t.is_some())));
        let (mut last, mut done) = (String::new(), false);
        // A range whose branch's commit record was refused makes the table
        // once it is opened again and its branch asks the anchor (RULES.md
        // D4236), so a commit is waited on until every range holds it.
        let made = cluster.eventually(|| {
            if !done && !everywhere() {
                done = committed(cluster, std::slice::from_ref(&sql), &mut last);
            }
            everywhere()
        });
        assert!(made, "{name} is made on every range, the last refused so: {last}\n{}", cluster.describe());
    }
    let split = if workload.lists() { "L" } else { "R" };
    let first = cluster.node(1).unwrap();
    let key = |k: i128| first.db.span_key(&table(split), &[Value::Exact(Decimal::new(k, 0))]).unwrap();
    cluster.bound(chain(CUTS.map(key)));
    let inserts: Vec<String> = workload
        .initial()
        .iter()
        .flat_map(|(k, a)| [format!("INSERT INTO R VALUES ({k}, NULL, {a})"), format!("INSERT INTO L VALUES ({k}, '')")])
        .collect();
    let count = format!("{}", workload.keys().len());
    let all = || reads(&first.db, "SELECT COUNT(*) FROM R", &count) && reads(&first.db, "SELECT COUNT(*) FROM L", &count);
    let mut last = String::new();
    let written = cluster.eventually(|| all() || committed(cluster, &inserts, &mut last));
    assert!(written, "every key's rows are written: {last}\n{}", probed(cluster));
}

/// The run of `workload` from `seed` through `faults`, its history and
/// what it did.
fn swept(seed: u64, workload: &Workload, (faults, txns): (Faults, u64)) -> (History, Counts) {
    let cluster = Cluster::new(seed, faults);
    made(&cluster, workload);
    cluster.fault(true);
    let spec = Spec {
        workload: workload.clone(),
        sessions: SESSIONS,
        txns,
        writers: Level::Serializable,
        readers: Level::Serializable,
        rollbacks: 50,
    };
    let mut store = Swept::new(&cluster, txns);
    let history = run(&mut store, &spec, seed);
    assert!(
        store.settled,
        "the cluster settles once the faults stop: prepared {:?}, kept {:?}\n{}",
        cluster.prepared(),
        cluster.kept(),
        cluster.describe()
    );
    let refused = std::mem::take(&mut store.refused);
    drop(store);
    checked(&cluster, workload, &history, &refused);
    let counts = cluster.counts();
    cluster.stop();
    (history, counts)
}

/// Checks a run's history and what the cluster holds, as the module's
/// documentation says.
fn checked(cluster: &Cluster, workload: &Workload, history: &History, refused: &[(u64, String)]) {
    let found = check(history);
    assert!(found.forbidden.is_empty(), "{workload:?}:\n{}\nthe history: {:#?}", found.report(), history.txns);
    let finals = history.txns.last().unwrap();
    let last = refused.iter().rev().take(4).collect::<Vec<_>>();
    assert_eq!(
        finals.outcome,
        Outcome::Committed,
        "the final reads commit: {finals:?}, the last refusals {last:?}\n{}",
        cluster.describe()
    );
    assert_eq!(cluster.prepared(), RANGES.map(|r| (r, 0)).to_vec(), "no branch stays prepared");
    let torn = cluster.torn();
    assert_eq!(torn.len(), 0, "no transaction rolled back on one range commits on another: {torn:02x?}\n{}", cluster.describe());
    assert_eq!(cluster.kept(), RANGES.map(|r| (r, 0)).to_vec(), "no decision stays kept awaiting a range\n{}", cluster.describe());
    assert_eq!(cluster.counts().stalls, 0, "every range link answers what asks an answer");
    assert_eq!(cluster.world.violation(), None, "the log groups stay safe");
    if workload.lists() {
        whole(history);
    }
    if let Some((accounts, total)) = workload.bank() {
        let audits = history.txns.iter().filter(|t| t.outcome == Outcome::Committed);
        for audit in audits.filter(|t| t.ops.iter().filter(|o| matches!(o, Op::Read { .. })).count() == accounts.len()) {
            let sum: i64 = audit.ops.iter().map(|o| if let Op::Read { amount, .. } = o { *amount } else { 0 }).sum();
            assert_eq!(sum, total, "an audit reads the bank's total: {audit:?}");
        }
    }
}

/// Checks that each transaction of a list-append history holds all its
/// appends in the final lists or none, all if its commit was answered,
/// none if it rolled back.
fn whole(history: &History) {
    let finals = history.txns.last().unwrap();
    let held: BTreeSet<u64> =
        finals.ops.iter().flat_map(|o| if let Op::ReadList { saw, .. } = o { saw.clone() } else { Vec::new() }).collect();
    for txn in &history.txns {
        let appended: Vec<u64> =
            txn.ops.iter().filter_map(|o| if let Op::Append { element, .. } = o { Some(*element) } else { None }).collect();
        let kept = appended.iter().filter(|e| held.contains(e)).count();
        let expected = match txn.outcome {
            Outcome::Committed => kept == appended.len(),
            Outcome::Aborted => kept == 0,
            Outcome::Unknown => kept == 0 || kept == appended.len(),
        };
        assert!(expected, "a transaction holds {kept} of its {} appends on the ranges: {txn:?}", appended.len());
    }
}

/// The seeds TURBOREL_SPAN_SEEDS gives, as a count from 0 or a range
/// `from..to`, or `SEEDS`.
fn seeds() -> std::ops::Range<u64> {
    let given = std::env::var("TURBOREL_SPAN_SEEDS").unwrap_or_default();
    match given.split_once("..") {
        Some((from, to)) => from.trim().parse().unwrap_or(SEEDS.start)..to.trim().parse().unwrap_or(SEEDS.end),
        None => given.trim().parse().map_or(SEEDS, |count| 0..count),
    }
}

/// Verifies: [EXTENSION] RULES.md D4231, D3776, D3777, D3788. Each seed
/// of the sweep runs each workload over three ranges through coordinators
/// and participants killed, range links cut and log primaries changed,
/// and every check of the module's documentation holds. A seed run again
/// runs alike, and a seed that fails is named.
#[test]
fn transactions_over_ranges_hold_through_faults_in_a_seed_sweep() {
    let seeds = seeds();
    let first = seeds.start;
    for seed in seeds {
        for workload in workloads() {
            let outcome = catch_unwind(AssertUnwindSafe(|| swept(seed, &workload, (SWEPT, TXNS))));
            let Ok(ran) = outcome else {
                panic!("seed {seed} fails {workload:?}; run it alone with TURBOREL_SPAN_SEEDS={seed}..{}", seed + 1)
            };
            if seed == first && workload.lists() {
                assert_eq!(swept(seed, &workload, (SWEPT, TXNS)), ran, "seed {seed} run again runs alike");
            }
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D4230, D3777. A coordinator killed at
/// each point of its commit, before the first PREPARE, between two,
/// after its own prepare record, after its decision and between two
/// COMMITs, leaves one decision that every range learns, the bank's
/// total kept and its history serializable.
#[test]
fn a_coordinator_killed_at_each_point_of_its_commit_leaves_one_decision() {
    let points = [Point::Preparing(0), Point::Preparing(1), Point::Prepared, Point::Decided, Point::Committing(0), Point::Committing(1)];
    for point in points {
        let faults = Faults { at: Some(point), ..Faults::default() };
        let (_, counts) = swept(7, &Workload::Bank { accounts: KEYS, each: 100 }, (faults, 40));
        assert_eq!(counts.killed_at.get(&format!("{point:?}")), Some(&1), "the coordinator was killed at {point:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md D4231, D3777. Nodes killed as their
/// branches answer PREPARED are started again, hold their branches
/// prepared, and learn each decision from its anchor, the lists whole on
/// every range.
#[test]
fn a_participant_killed_after_it_prepared_learns_the_decision() {
    let faults = Faults { participant: 200, ..Faults::default() };
    let (_, counts) = swept(3, &Workload::ListAppend { keys: KEYS }, (faults, 40));
    assert!(counts.participants > 0, "a participant was killed: {counts:?}");
}

/// Verifies: [EXTENSION] RULES.md D4297. Seed 1 of the sweep, whose
/// anchors find branches before them in the global order as they commit,
/// runs each workload to its checks. Regression test (R-TEST-7). An anchor
/// on the sweep's one thread waited for a branch that only a later turn
/// of that thread would decide, and the sweep hung.
#[test]
fn an_anchor_on_the_sweeps_one_thread_waits_for_no_branch() {
    for workload in workloads() {
        swept(1, &workload, (SWEPT, TXNS));
    }
}

/// Verifies: [EXTENSION] RULES.md D4298, D4299, D4302, D4303, D4304,
/// D4231. Seeds 0, 4, 5, 7, 12 and 14 of the sweep run its lists to their
/// checks, and seed 16 its registers. Regression test (R-TEST-7). Seed 0
/// rolled back on one range a transaction its other ranges committed, a
/// branch that only read having written no commit record, and then hung
/// as the outcomes job waited for a branch only it would ask. Seed 4 kept
/// two branches creating one table prepared in the log, the first's abort
/// record lost after it let the name go, and no opening could keep both.
/// Seed 14 kept two branches writing one row so, and its writer, failing
/// at each promotion, replayed its whole log again round after round.
/// Seeds 5 and 7 lost a PREPARED as it was
/// sent, and its branch, never noted as one with no link, waited prepared
/// for good while the sweep hung behind it. Seed 12 began its final reads
/// while a node whose log had failed was yet to open its database again,
/// which ended their session. Seed 16 kept a decision on an anchor whose
/// job asked LEARNED? once and was told not yet, and the sweep, which
/// asks for a node's job again as its thread would after its wait, did so
/// only for branches prepared.
#[test]
fn the_sweeps_seeds_that_failed_before_run_to_their_checks() {
    for seed in [0, 4, 5, 7, 12, 14] {
        swept(seed, &Workload::ListAppend { keys: KEYS }, (SWEPT, TXNS));
    }
    swept(16, &Workload::Register { keys: KEYS }, (SWEPT, TXNS));
}
