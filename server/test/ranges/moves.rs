//! Keys moved between ranges while transactions over them run (RULES.md
//! D3612 to D3617): ranges split and merged under concurrent transfers,
//! with no row lost or held twice; a split or a merge cut off and run
//! again; moves refused; and a connection naming a range refused by a
//! server of no cluster (D3610).

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use turborel::db::Database;
use turborel_client::connection::{self, Connection, Outcome, Trust};
use turborel_client::ranges::{Connect, RangeError, Ranges, Route, SCHEMA_DEFAULT, State};
use turborel_client::target::{Target, connect_to};
use turborel_client::told::Offer;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Level, check, run};
use turborel_test_support::ranges::RangesStore;
use turborel_test_support::server::{Running, start};

/// `count` servers, ranges 1 up, each of a database of its own.
fn servers(count: usize) -> Vec<(Running, Database)> {
    (0..count)
        .map(|_| {
            let db = Database::new();
            (start(&db, &[]), db)
        })
        .collect()
}

/// A connection to range `range` of `servers`.
fn connected(servers: &[(Running, Database)], range: u64) -> Connection<TcpStream> {
    let mut connection = connection::connect(servers[usize::try_from(range - 1).unwrap()].0.address, "X", &mut Trust).unwrap();
    // A step that hangs fails the test instead of holding it.
    connection.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    connection
}

/// A client of `servers`' ranges, `me` its number, that sends every key
/// to range 1 first and learns the rest from the ranges' bounds.
fn client(servers: &[(Running, Database)], me: u64) -> Arc<Ranges> {
    let addresses: Vec<_> = servers.iter().map(|(s, _)| s.address).collect();
    let connect: Connect = Arc::new(move |range| {
        let mut connection = connect_to(&Target::Tcp(addresses[usize::try_from(range - 1).unwrap()]), "X", &mut Trust)?;
        connection.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(connection)
    });
    let route: Route = Arc::new(|_: &str| 1);
    Arc::new(Ranges::new(connect, route, SCHEMA_DEFAULT, (me, Duration::from_secs(30))))
}

/// The accounts, `a00` up.
fn accounts(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("a{n:02}")).collect()
}

/// Ranges 1 to `count` made, range 1 holding every key, and `accounts`
/// each holding 100.
fn seeded(servers: &[(Running, Database)], accounts: &[String]) -> Arc<Ranges> {
    let first = client(servers, 0);
    let all: Vec<u64> = (1..=u64::try_from(servers.len()).unwrap()).collect();
    first.prepare_ranges(&all).unwrap();
    first.bound(1).unwrap();
    let mut txn = first.begin();
    for account in accounts {
        txn.put(account, "100");
    }
    txn.commit().unwrap();
    first
}

/// The keys each range's table KV holds, as SQL reads them, by range.
fn held(servers: &[(Running, Database)]) -> Vec<Vec<String>> {
    (1..=u64::try_from(servers.len()).unwrap())
        .map(|range| match connected(servers, range).query("SELECT K FROM RANGES.KV ORDER BY K").unwrap() {
            Outcome::Rows { rows, .. } => rows.iter().map(|row| row[0].to_string()).collect(),
            Outcome::Done(_) => Vec::new(),
        })
        .collect()
}

/// Checks that every account is held by one range only, within its
/// bounds, and that a range forwarded holds none.
fn each_once(ranges: &Ranges, servers: &[(Running, Database)], accounts: &[String]) {
    let held = held(servers);
    for account in accounts {
        let holders: Vec<usize> = (0..held.len()).filter(|r| held[*r].contains(account)).collect();
        assert_eq!(holders.len(), 1, "{account} is held by ranges {holders:?}: {held:?}");
    }
    for (at, keys) in held.iter().enumerate() {
        let bounds = ranges.bounds(u64::try_from(at + 1).unwrap()).unwrap();
        let Some(bounds) = bounds else {
            assert!(keys.is_empty(), "range {} keeps no bounds and holds {keys:?}", at + 1);
            continue;
        };
        let serving = bounds.state == State::Serving;
        assert!(keys.iter().all(|k| serving && bounds.takes(k)), "range {} of {bounds:?} holds {keys:?}", at + 1);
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

/// The accounts' total, read in one transaction, read again while a
/// conflict refuses it.
fn total(ranges: &Arc<Ranges>, accounts: &[String]) -> i64 {
    for _ in 0_u32..500_u32 {
        let mut txn = ranges.begin();
        let read: Result<Vec<Option<String>>, RangeError> = accounts.iter().map(|a| txn.get(a)).collect();
        match read {
            Ok(values) => {
                txn.commit().unwrap();
                return values.iter().map(|v| v.as_deref().unwrap().parse::<i64>().unwrap()).sum();
            }
            Err(RangeError::Conflict(_)) => std::thread::sleep(Duration::from_millis(5)),
            Err(e @ (RangeError::Unknown(_) | RangeError::Failed(_))) => panic!("an audit failed: {e}"),
        }
    }
    panic!("no audit read the accounts in 500 tries")
}

/// Transfers among `accounts` by client `me` until `stop`, auditing the
/// total every tenth, giving how many committed. A conflict, as a move
/// refuses a step that read the bounds it changed, is run again.
fn transfers(ranges: &Arc<Ranges>, me: usize, accounts: &[String], stop: &AtomicBool) -> u32 {
    let (mut done, mut i) = (0_u32, 0_usize);
    let expected = i64::try_from(accounts.len()).unwrap() * 100;
    while !stop.load(Ordering::Acquire) || i < 20 {
        let (from, to) = (&accounts[(i * 7 + me) % accounts.len()], &accounts[(i * 3 + 1) % accounts.len()]);
        // A transfer to the same account would put twice to one key.
        let moved = if from == to { Err(RangeError::Conflict(String::new())) } else { transfer(ranges, from, to) };
        match moved {
            Ok(()) => done += 1,
            Err(RangeError::Conflict(_)) => {}
            Err(e) => panic!("a transfer by client {me} failed: {e}"),
        }
        if i % 10 == 0 {
            assert_eq!(total(ranges, accounts), expected, "an audit by client {me}");
        }
        i += 1;
    }
    done
}

/// Verifies: [EXTENSION] RULES.md D3612, D3613, D3614, D3615, D3616.
/// Range 1 holds twenty accounts; four clients move amounts between them
/// at once, each sending every key to range 1 first, while range 1 is
/// split at a10 into range 2, range 2 at a15 into range 3, range 3
/// merged back into range 2 and range 2 into range 1. Every audit reads
/// the first total, every account is held by one range only and within
/// its bounds after each move, the ranges merged away hold nothing and
/// send every step on, and transfers commit throughout.
#[test]
fn ranges_split_and_merge_under_transfers_losing_and_doubling_no_row() {
    let servers = servers(3);
    let accounts = accounts(20);
    let first = seeded(&servers, &accounts);
    let stop = AtomicBool::new(false);
    let committed: u32 = std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=4_usize)
            .map(|me| {
                let (ranges, accounts, stop) = (client(&servers, u64::try_from(me).unwrap()), &accounts, &stop);
                scope.spawn(move || transfers(&ranges, me, accounts, stop))
            })
            .collect();
        let pause = || std::thread::sleep(Duration::from_millis(300));
        pause();
        first.split(1, "a10", 2).unwrap();
        each_once(&first, &servers, &accounts);
        pause();
        first.split(2, "a15", 3).unwrap();
        each_once(&first, &servers, &accounts);
        pause();
        first.merge(2, 3).unwrap();
        each_once(&first, &servers, &accounts);
        pause();
        first.merge(1, 2).unwrap();
        each_once(&first, &servers, &accounts);
        stop.store(true, Ordering::Release);
        workers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    assert!(committed > 40, "{committed} transfers committed");
    assert_eq!(total(&first, &accounts), 2000);
    assert_eq!(first.bounds(1).unwrap().map(|b| (b.low, b.high)), Some((String::new(), None)), "range 1 holds every key again");
    assert_eq!(first.bounds(2).unwrap().map(|b| (b.state, b.peer)), Some((State::Forwarded, 1)));
    assert_eq!(first.bounds(3).unwrap().map(|b| (b.state, b.peer)), Some((State::Forwarded, 2)));
}

/// Verifies: [EXTENSION] RULES.md D3109, D3614, D3615. List-append and
/// bank histories of interleaved sessions over keys a split and then a
/// merge move as they run show no phenomenon SERIALIZABLE excludes, and
/// enough commit.
#[test]
fn transactions_stay_serializable_as_their_keys_move() {
    for workload in [Workload::ListAppend { keys: 6 }, Workload::Bank { accounts: 6, each: 100 }] {
        let servers = servers(2);
        let first = client(&servers, 0);
        first.prepare_ranges(&[1, 2]).unwrap();
        first.bound(1).unwrap();
        let mut store = RangesStore::new(client(&servers, 1), &workload, true);
        let spec = Spec {
            workload: workload.clone(),
            sessions: 4,
            txns: 200,
            writers: Level::Serializable,
            readers: Level::Serializable,
            rollbacks: 50,
        };
        let history = std::thread::scope(|scope| {
            let moving = scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                first.split(1, "r3", 2).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                first.merge(1, 2).unwrap();
            });
            let history = run(&mut store, &spec, 3);
            moving.join().unwrap();
            history
        });
        let checked = check(&history);
        assert_eq!(checked.forbidden.len(), 0, "{workload:?}:\n{}", checked.report());
        assert!(checked.committed > 30, "{workload:?}: {} committed", checked.committed);
    }
}

/// Runs `sql` on range `range` of `servers`, committed.
fn on(servers: &[(Running, Database)], range: u64, sql: &str) {
    let mut c = connected(servers, range);
    c.query(sql).unwrap();
    c.query("COMMIT").unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3614, D3615. A split cut off once range
/// 1 ended at its key and half its rows were copied, run again, finishes:
/// range 2 serves the keys from the split up, each once. A merge cut off
/// once range 2 began to merge, run again, finishes too.
#[test]
fn a_move_cut_off_is_finished_by_running_it_again() {
    let servers = servers(2);
    let accounts = accounts(10);
    let first = seeded(&servers, &accounts);
    on(&servers, 2, "INSERT INTO RANGES.BOUNDS VALUES (1, 'I', 'a05', NULL, 1, 0, 1)");
    on(&servers, 1, "UPDATE RANGES.BOUNDS SET HI = 'a05', ABOVE = 2");
    on(&servers, 2, "INSERT INTO RANGES.KV (K, V, WTS, RTS) VALUES ('a05', '=100', 1, 1), ('a06', '=100', 1, 1)");
    first.split(1, "a05", 2).unwrap();
    each_once(&first, &servers, &accounts);
    assert_eq!(held(&servers)[1].len(), 5);
    assert_eq!(first.bounds(2).unwrap().map(|b| b.state), Some(State::Serving));
    assert_eq!(total(&first, &accounts), 1000);

    on(&servers, 2, "UPDATE RANGES.BOUNDS SET STATE = 'M', PEER = 1");
    first.merge(1, 2).unwrap();
    each_once(&first, &servers, &accounts);
    assert_eq!(held(&servers)[0].len(), 10);
    assert_eq!(total(&first, &accounts), 1000);
    first.merge(1, 2).unwrap();
    assert_eq!(total(&first, &accounts), 1000, "a merge finished, run again, changes nothing");
}

/// Verifies: [EXTENSION] RULES.md D3612, D3614, D3615, D3617. A split into
/// a range that holds rows, at a key the range does not serve on both
/// sides of, or of a range keeping no bounds, is refused, and so is a
/// merge of ranges not next to each other, or into a range other than the
/// one a range was merged into. A range merged away is never split into,
/// and bounds given a range that keeps others are refused; given again
/// alike, they change nothing.
#[test]
fn moves_that_make_no_sense_are_refused() {
    let servers = servers(3);
    let accounts = accounts(4);
    let first = seeded(&servers, &accounts);
    let refused = |outcome: Result<(), RangeError>| match outcome {
        Err(RangeError::Failed(failure)) => failure.sqlcode == -910,
        Ok(()) | Err(RangeError::Conflict(_) | RangeError::Unknown(_)) => false,
    };
    assert!(refused(first.split(2, "a02", 3)), "range 2 keeps no bounds");
    assert!(refused(first.split(1, "", 2)), "nothing below the key");
    first.bound(1).unwrap();
    on(&servers, 3, "INSERT INTO RANGES.KV (K, V, WTS, RTS) VALUES ('z', '=1', 1, 1)");
    assert!(refused(first.split(1, "a02", 3)), "range 3 holds a row");
    first.split(1, "a02", 2).unwrap();
    assert!(refused(first.merge(2, 1)), "range 2 is above range 1");
    first.merge(1, 2).unwrap();
    assert!(refused(first.split(1, "a01", 2)), "range 2 was merged away, its number never used again");
    assert!(refused(first.split(1, "a02", 2)), "not even at the key it was split at");
    assert!(refused(first.bound(2)), "range 2 keeps bounds");
    assert_eq!(total(&first, &accounts), 400);
}

/// Verifies: [EXTENSION] RULES.md D3610. A server of no cluster refuses a
/// connection that asks for `range` and names a range, with SQLSTATE
/// 08004, and serves one that names a range without asking for `range`,
/// as a client of an earlier release would.
#[test]
fn a_server_of_no_cluster_refuses_a_connection_naming_a_range() {
    let servers = servers(1);
    let stream = TcpStream::connect(servers[0].0.address).unwrap();
    let refused = Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(1)).unwrap_err();
    assert_eq!(refused.sqlstate, "08004", "{refused}");
    let stream = TcpStream::connect(servers[0].0.address).unwrap();
    let mut served = Connection::open_offering(stream, ("X", &mut Trust), Offer::none().attribute("range", "1")).unwrap();
    served.query("VALUES 1").unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3613, D3614, D3615. A split of range 1
/// into range 2, below range 3 that an earlier split made, tells range 3
/// that range 2 is below it, and a merge of range 2 back into range 1
/// tells range 3 that range 1 is. A client that learned nothing reaches
/// every key from range 3 down.
#[test]
fn a_move_tells_the_range_above_it() {
    let servers = servers(3);
    let accounts = accounts(6);
    let first = seeded(&servers, &accounts);
    first.split(1, "a04", 3).unwrap();
    first.split(1, "a02", 2).unwrap();
    assert_eq!(first.bounds(3).unwrap().map(|b| (b.below, b.above)), Some((2, 0)));
    assert_eq!(first.bounds(2).unwrap().map(|b| (b.below, b.above)), Some((1, 3)));
    let fresh = client(&servers, 9);
    let mut txn = fresh.begin();
    assert_eq!(txn.get("a00").unwrap().as_deref(), Some("100"), "reached from range 1");
    txn.commit().unwrap();
    first.merge(1, 2).unwrap();
    assert_eq!(first.bounds(3).unwrap().map(|b| (b.below, b.above)), Some((1, 0)));
    assert_eq!(first.bounds(1).unwrap().map(|b| (b.high, b.above)), Some((Some("a04".to_owned()), 3)));
    let addresses: Vec<_> = servers.iter().map(|(s, _)| s.address).collect();
    let connect: Connect = Arc::new(move |range| connect_to(&Target::Tcp(addresses[usize::try_from(range - 1).unwrap()]), "X", &mut Trust));
    let from_above = Arc::new(Ranges::new(connect, Arc::new(|_: &str| 3), SCHEMA_DEFAULT, (10, Duration::from_secs(30))));
    let mut txn = from_above.begin();
    let read: Vec<_> = accounts.iter().map(|a| txn.get(a).unwrap()).collect();
    assert!(read.iter().all(|v| v.as_deref() == Some("100")), "{read:?}");
    txn.commit().unwrap();
    each_once(&first, &servers, &accounts);
}
