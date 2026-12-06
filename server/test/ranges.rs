//! Transactions over ranges, each range served by a server of its own,
//! coordinated by their clients (RULES.md D3108, D3109). Histories of
//! interleaved sessions are checked by the history checker, and a bank's
//! transfers between ranges on threads of their own keep its total. Keys
//! moved between ranges as transactions run are in `ranges/moves.rs`.

mod moves;

use std::sync::Arc;
use std::time::Duration;

use turborel::db::Database;
use turborel_client::connection::Trust;
use turborel_client::ranges::{Connect, RangeError, Ranges, Route, SCHEMA_DEFAULT};
use turborel_client::target::{Target, connect_to};
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Level, check, run};
use turborel_test_support::ranges::RangesStore;
use turborel_test_support::server::{Running, start};

/// Two servers, ranges 1 and 2, each of a database of its own.
fn two_ranges() -> Vec<(Running, Database)> {
    (0..2)
        .map(|_| {
            let db = Database::new();
            (start(&db, &[]), db)
        })
        .collect()
}

/// A client of `servers`' ranges, `me` its number, its records PENDING
/// for `deadline`. A key's range is 1 for an even last digit, else 2.
fn client(servers: &[(Running, Database)], me: u64, deadline: Duration) -> Arc<Ranges> {
    Arc::new(ranges_of(servers, me, deadline))
}

/// The client `client` makes, not yet shared.
fn ranges_of(servers: &[(Running, Database)], me: u64, deadline: Duration) -> Ranges {
    let addresses: Vec<_> = servers.iter().map(|(s, _)| s.address).collect();
    let connect: Connect = Arc::new(move |range| {
        let index = usize::try_from(range - 1).unwrap();
        let mut connection = connect_to(&Target::Tcp(addresses[index]), "X", &mut Trust)?;
        // A step that hangs fails the test instead of holding it.
        connection.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(connection)
    });
    let route: Route = Arc::new(|key: &str| if key.bytes().last().unwrap_or(b'0').is_multiple_of(2) { 1 } else { 2 });
    Ranges::new(connect, route, SCHEMA_DEFAULT, (me, deadline))
}

/// A store over two new ranges holding `workload`'s keys before any write.
fn store(servers: &[(Running, Database)], workload: &Workload) -> RangesStore {
    let ranges = client(servers, 1, Duration::from_secs(30));
    ranges.prepare_ranges(&[1, 2]).unwrap();
    RangesStore::new(ranges, workload, true)
}

/// Verifies: [EXTENSION] RULES.md D3109. List-append, register and bank
/// histories of interleaved sessions, each transaction over keys of both
/// ranges, show no phenomenon SERIALIZABLE excludes: no G0, G1, G-single,
/// G2, and no wrong bank total. Conflicts are refused, and enough commit.
#[test]
fn transactions_over_ranges_are_serializable() {
    let workloads = [Workload::ListAppend { keys: 6 }, Workload::Register { keys: 6 }, Workload::Bank { accounts: 6, each: 100 }];
    for workload in workloads {
        for seed in 0..2 {
            let servers = two_ranges();
            let mut store = store(&servers, &workload);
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
        match read {
            Ok(values) => {
                txn.commit().unwrap();
                return values.iter().map(|v| v.as_deref().unwrap().parse::<i64>().unwrap()).sum();
            }
            Err(RangeError::Conflict(_)) => std::thread::sleep(Duration::from_millis(5)),
            Err(e @ (RangeError::Unknown(_) | RangeError::Failed(_))) => panic!("an audit failed: {e}"),
        }
    }
    panic!("no audit read the accounts in 200 tries")
}

/// Verifies: [EXTENSION] RULES.md D3109. Four clients on threads of their
/// own move amounts between accounts of both ranges at once; the total
/// read across the ranges is always what it was at first, and transfers
/// commit.
#[test]
fn concurrent_transfers_over_ranges_keep_the_total() {
    let servers = two_ranges();
    let accounts = ["a0", "a1", "a2", "a3"];
    let first = client(&servers, 0, Duration::from_secs(30));
    first.prepare_ranges(&[1, 2]).unwrap();
    let mut txn = first.begin();
    for account in accounts {
        txn.put(account, "100");
    }
    txn.commit().unwrap();
    let committed: u32 = std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=4u64)
            .map(|me| {
                let ranges = client(&servers, me, Duration::from_secs(30));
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
fn transfers(ranges: &Arc<Ranges>, me: u64, accounts: &[&str; 4]) -> u32 {
    let mut done = 0u32;
    for i in 0..40usize {
        let (from, to) = (accounts[(i + usize::try_from(me).unwrap()) % 4], accounts[(i * 3 + 1) % 4]);
        if from != to && transfer(ranges, from, to).is_ok() {
            done += 1;
        }
        if i % 10 == 0 {
            assert_eq!(total(ranges, accounts), 400, "an audit by client {me}");
        }
    }
    done
}

/// Verifies: [EXTENSION] RULES.md D3109. A transaction whose coordinator
/// died after its anchor recorded it PENDING and its ranges prepared it
/// blocks a reader no longer than its deadline: the reader then aborts it
/// at its anchor and reads past it. A transaction that read a key a
/// transaction of a later timestamp wrote since is refused its write.
#[test]
fn a_dead_coordinators_transaction_is_aborted_past_its_deadline() {
    let servers = two_ranges();
    let ranges = client(&servers, 1, Duration::from_millis(50));
    ranges.prepare_ranges(&[1, 2]).unwrap();
    let mut seed = ranges.begin();
    seed.put("k0", "first");
    seed.put("k1", "first");
    seed.commit().unwrap();

    let mut dead = ranges.begin();
    dead.put("k0", "lost");
    dead.put("k1", "lost");
    dead.prepare().unwrap();
    drop(dead);
    std::thread::sleep(Duration::from_millis(100));
    let mut reader = ranges.begin();
    assert_eq!(reader.get("k0").unwrap().as_deref(), Some("first"));
    assert_eq!(reader.get("k1").unwrap().as_deref(), Some("first"));
    reader.commit().unwrap();

    let mut stale = ranges.begin();
    assert_eq!(stale.get("k0").unwrap().as_deref(), Some("first"));
    let mut later = ranges.begin();
    later.put("k0", "second");
    later.commit().unwrap();
    stale.put("k0", "from a stale read");
    assert!(matches!(stale.commit(), Err(RangeError::Conflict(_))), "the stale read is refused");
}

/// Verifies: [EXTENSION] RULES.md D3924. A client's steps wait on others
/// for its wait limit. With a limit of zero, a read that meets an intent
/// still pending is refused at once with a conflict, and a transaction
/// pushed by a later read is refused rather than pushed. With the default,
/// the client's deadline, the same transaction is pushed and commits, and
/// a reader meeting the intent of a record left PENDING with that deadline
/// waits it out and reads past it, with no sleep of its own.
#[test]
fn a_clients_steps_wait_on_others_for_its_wait_limit() {
    let servers = two_ranges();
    let held = client(&servers, 1, Duration::from_secs(600));
    held.prepare_ranges(&[1, 2]).unwrap();
    let impatient = Arc::new(ranges_of(&servers, 2, Duration::from_secs(600)).waiting(Duration::ZERO));
    let mut dead = held.begin();
    dead.put("k0", "lost");
    dead.prepare().unwrap();
    drop(dead);
    assert!(matches!(impatient.begin().get("k0"), Err(RangeError::Conflict(_))), "refused at once");

    let pushed = |ranges: &Arc<Ranges>| {
        let mut first = ranges.begin();
        assert_eq!(first.get("k2").unwrap(), None);
        let mut later = held.begin();
        assert_eq!(later.get("k2").unwrap(), None);
        later.commit().unwrap();
        first.put("k2", "pushed");
        first.commit()
    };
    assert!(matches!(pushed(&impatient), Err(RangeError::Conflict(_))), "no push within no time");
    pushed(&held).unwrap();

    let short = client(&servers, 3, Duration::from_millis(50));
    let mut left = short.begin();
    left.put("k4", "lost");
    left.prepare().unwrap();
    drop(left);
    assert_eq!(short.begin().get("k4").unwrap(), None, "waited past the deadline");
}
