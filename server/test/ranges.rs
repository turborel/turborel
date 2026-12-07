//! Transactions over ranges, run as SQL by the ranges client on one
//! connection to a node that coordinates them (RULES.md D3792, D3108,
//! D3109). Four ranges are databases of this process linked by channels
//! (`turborel_test_support::spans`): ranges 1 to 3 hold the keys of
//! RANGES.KV, and range 4, which holds none of them, serves the client
//! and coordinates every transaction over the three. Histories of
//! interleaved sessions are checked by the history checker, and a bank's
//! transfers between ranges on threads of their own keep its total. A
//! connection naming a range at a server of no cluster is in
//! `ranges/named.rs`.

mod named;

use std::sync::Arc;
use std::time::Duration;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::value::Value;
use turborel_client::connection::Trust;
use turborel_client::ranges::{Open, RangeError, Ranges, SCHEMA_DEFAULT};
use turborel_client::target::{Target, connect_to};
use turborel_test_support::database::rows;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Level, check, run};
use turborel_test_support::ranges::RangesStore;
use turborel_test_support::server::{Running, start};
use turborel_test_support::spans::LocalRanges;

/// The definition of KV, as the ranges client makes it.
const KV: &str = "CREATE SCHEMA RANGES AUTHORIZATION X CREATE TABLE KV (K VARCHAR(1000) PRIMARY KEY, V VARCHAR(32000))";
/// The keys range 2 holds from; range 1 holds those below.
const SECOND: &str = "l3";
/// The keys range 3 holds from, up to the end of KV's keys.
const THIRD: &str = "r2";

/// The ranges' databases, range N's at N - 1, and the server of range 4,
/// the coordinator.
struct Spanned {
    dbs: Vec<Database>,
    server: Running,
    _ranges: Arc<LocalRanges>,
}

/// KV's name.
fn kv() -> QualifiedName {
    QualifiedName { auth: SCHEMA_DEFAULT.into(), ident: "KV".into() }
}

/// Four ranges as the module's documentation tells: range 4's database
/// given the ranger and served, KV made there by the client and on ranges
/// 1 to 3 with the tag range 4 drew, and each range told its bounds,
/// range 4's past every key of KV.
fn spanned() -> Spanned {
    let dbs: Vec<Database> = (0..4).map(|_| Database::new()).collect();
    let ranges = LocalRanges::new(4);
    for (n, db) in (1_u64..=3).zip(&dbs) {
        ranges.hold(n, db);
    }
    let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
    dbs[3].set_ranger(Some(given)).unwrap();
    let server = start(&dbs[3], &[]);
    let spanned = Spanned { dbs, server, _ranges: ranges };
    Ranges::new(open(&spanned), SCHEMA_DEFAULT).prepare().unwrap();
    let tag = spanned.dbs[3].span_tag(&kv()).unwrap().unwrap();
    for db in &spanned.dbs[..3] {
        db.session("X").set_span_tags(vec![(kv(), tag)]).unwrap();
        db.schema(KV).unwrap();
    }
    let key = |k: &str| spanned.dbs[3].span_key(&kv(), &[Value::Char(k.into())]).unwrap();
    let (second, third, past) = (key(SECOND), key(THIRD), tag.checked_add(1).unwrap().to_be_bytes().to_vec());
    let bounds = [
        Bounds::serving(1, Interval { low: Vec::new(), high: Some(second.clone()) }, (0, 2)),
        Bounds::serving(2, Interval { low: second, high: Some(third.clone()) }, (1, 3)),
        Bounds::serving(3, Interval { low: third, high: Some(past.clone()) }, (2, 4)),
        Bounds::serving(4, Interval { low: past, high: None }, (3, 0)),
    ];
    for (db, told) in spanned.dbs.iter().zip(bounds) {
        db.set_span_bounds(told).unwrap();
    }
    spanned
}

/// What connects to range 4's server as X.
fn open(spanned: &Spanned) -> Open {
    let address = spanned.server.address;
    Arc::new(move || {
        let mut connection = connect_to(&Target::Tcp(address), "X", &mut Trust)?;
        // A statement that hangs fails the test instead of holding it.
        connection.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(connection)
    })
}

/// A client of `spanned`'s ranges, every transaction on range 4.
fn client(spanned: &Spanned) -> Arc<Ranges> {
    Arc::new(Ranges::new(open(spanned), SCHEMA_DEFAULT))
}

/// The keys range `range`, of 1 to 3, holds of KV, read on its own
/// database, which is given no ranger and so reads its own rows alone.
fn held(spanned: &Spanned, range: usize) -> Vec<String> {
    rows(&spanned.dbs[range - 1].session("X"), "SELECT K FROM RANGES.KV ORDER BY K").unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3792, D3109. List-append, register and
/// bank histories of interleaved sessions of the ranges client, each
/// transaction over keys of ranges 1 to 3 coordinated by range 4, show no
/// phenomenon SERIALIZABLE excludes: no G0, G1, G-single, G2, and no
/// wrong bank total. Conflicts are refused, and enough commit. Each
/// workload's keys lie on more than one of the three ranges.
#[test]
fn transactions_over_ranges_are_serializable() {
    let workloads = [Workload::ListAppend { keys: 6 }, Workload::Register { keys: 6 }, Workload::Bank { accounts: 6, each: 100 }];
    for workload in workloads {
        for seed in 0..2 {
            let spanned = spanned();
            let mut store = RangesStore::new(client(&spanned), &workload, true);
            let spec = Spec {
                workload: workload.clone(),
                sessions: 4,
                txns: 120,
                writers: Level::Serializable,
                readers: Level::Serializable,
                rollbacks: 50,
            };
            let history = run(&mut store, &spec, seed);
            let checked = check(&history);
            assert_eq!(checked.forbidden.len(), 0, "{workload:?}, seed {seed}:\n{}", checked.report());
            assert!(checked.committed > 30, "{workload:?}, seed {seed}: {} committed", checked.committed);
            let holding = (1..=3).filter(|&range| !held(&spanned, range).is_empty()).count();
            assert!(holding >= 2, "{workload:?}, seed {seed}: {holding} ranges hold keys");
        }
    }
}

/// Moves 1 from `from` to `to` in one transaction over ranges.
fn transfer(ranges: &Arc<Ranges>, from: &str, to: &str) -> Result<(), RangeError> {
    let mut txn = ranges.begin();
    let a: i64 = txn.get(from)?.unwrap().parse().unwrap();
    let b: i64 = txn.get(to)?.unwrap().parse().unwrap();
    txn.put(from, &(a - 1).to_string());
    txn.put(to, &(b + 1).to_string());
    txn.commit()
}

/// The accounts' total, read in one transaction, which a conflict refuses
/// and another reads again.
fn total(ranges: &Arc<Ranges>, accounts: &[&str]) -> i64 {
    for _ in 0_u32..200_u32 {
        let mut txn = ranges.begin();
        let read: Result<Vec<Option<String>>, RangeError> = accounts.iter().map(|a| txn.get(a)).collect();
        // A reader is refused at its commit too, if a transfer it read
        // past committed first.
        match read.and_then(|values| txn.commit().map(|()| values)) {
            Ok(values) => return values.iter().map(|v| v.as_deref().unwrap().parse::<i64>().unwrap()).sum(),
            Err(RangeError::Conflict(_)) => std::thread::sleep(Duration::from_millis(5)),
            Err(e @ (RangeError::Unknown(_) | RangeError::Failed(_))) => panic!("an audit failed: {e}"),
        }
    }
    panic!("no audit read the accounts in 200 tries")
}

/// Verifies: [EXTENSION] RULES.md D3792, D3109. Four clients on threads
/// of their own move amounts between accounts of ranges 1, 2 and 3 at
/// once, each transaction coordinated by range 4; the total read across
/// the ranges is always what it was at first, and transfers commit.
#[test]
fn concurrent_transfers_over_ranges_keep_the_total() {
    let spanned = spanned();
    let accounts = ["a0", "m1", "s2", "z3"];
    let first = client(&spanned);
    let mut txn = first.begin();
    for account in accounts {
        txn.put(account, "100");
    }
    txn.commit().unwrap();
    assert_eq!([held(&spanned, 1), held(&spanned, 2), held(&spanned, 3)], [vec!["a0"], vec!["m1"], vec!["s2", "z3"]]);
    let committed: u32 = std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=4_usize)
            .map(|me| {
                let ranges = client(&spanned);
                scope.spawn(move || transfers(&ranges, me, &accounts))
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    assert!(committed > 20, "{committed} transfers committed");
    assert_eq!(total(&first, &accounts), 400);
}

/// Forty transfers among `accounts` by client `me`, auditing the total
/// every tenth, giving how many committed.
fn transfers(ranges: &Arc<Ranges>, me: usize, accounts: &[&str; 4]) -> u32 {
    let mut done = 0u32;
    for i in 0..40usize {
        let (from, to) = (accounts[(i + me) % 4], accounts[(i * 3 + 1) % 4]);
        if from != to && transfer(ranges, from, to).is_ok() {
            done += 1;
        }
        if i % 10 == 0 {
            assert_eq!(total(ranges, accounts), 400, "an audit by client {me}");
        }
    }
    done
}

/// Verifies: [EXTENSION] RULES.md D3792. A transaction's own write is
/// what it reads of the key, a key with no row reads as none, and a
/// transaction rolled back or dropped leaves nothing. A commit of a key
/// another transaction wrote since it read it is refused as a conflict,
/// to be run again, and the other's write is kept.
#[test]
fn a_transaction_reads_its_writes_and_a_stale_one_is_refused() {
    let spanned = spanned();
    let ranges = client(&spanned);
    let mut txn = ranges.begin();
    assert_eq!(txn.get("a").unwrap(), None);
    txn.put("a", "1");
    assert_eq!(txn.get("a").unwrap().as_deref(), Some("1"));
    txn.rollback();
    let mut dropped = ranges.begin();
    dropped.put("z", "lost");
    assert_eq!(dropped.get("m").unwrap(), None);
    drop(dropped);
    assert!((1..=3).all(|r| held(&spanned, r).is_empty()), "nothing was written");

    let mut stale = ranges.begin();
    assert_eq!(stale.get("m").unwrap(), None);
    let mut later = ranges.begin();
    later.put("m", "second");
    later.commit().unwrap();
    stale.put("m", "from a stale read");
    assert!(matches!(stale.commit(), Err(RangeError::Conflict(_))), "the stale read is refused");
    let mut read = ranges.begin();
    assert_eq!(read.get("m").unwrap().as_deref(), Some("second"));
    read.commit().unwrap();
}
