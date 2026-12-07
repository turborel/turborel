//! Keys handed off between compute nodes in one process (RULES.md D3789,
//! D3790): the writers of three ranges, linked over TCP, hand keys from
//! range to range by ALTER RANGE while transfers between accounts run on
//! range 1's writer.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use turborel::db::Database;
use turborel::error::Code;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::compute::ComputeNode;
use super::super::compute::linked::Links;
use super::nodes::{LogNodes, compute_config, page_node_of};
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::settings::REPLICATION_TLS;

/// The accounts, each holding 100 at first.
const ACCOUNTS: i64 = 200;

/// What the transfer threads share: whether to stop, how many committed,
/// and the lock a count of the accounts holds to pause them.
type Running<'a> = (&'a Arc<AtomicBool>, &'a Arc<AtomicU64>, &'a Arc<RwLock<()>>);

/// The writer of `range` taking range links at `link`, and its database.
fn linked(range: u64, (log_nodes, page, link): (&LogNodes, &str, &str), runtime: &tokio::runtime::Runtime) -> (ComputeNode, Database) {
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    let mut config = compute_config(range, log_nodes, page);
    config.link = listening_at(link);
    let links = Links::listen(&db, &config, runtime.handle()).unwrap();
    let node = ComputeNode::start(&db, &config).unwrap();
    node.linked(links);
    (node, db)
}

/// Runs `sql` as OPS on `db` until no bounds lock held past its wait
/// refuses it.
fn handed(db: &Database, sql: &str) {
    loop {
        match db.session("OPS").run(sql) {
            Ok(_) => return,
            Err(e) => assert_eq!(e.code, Code::Conflict, "{sql}: {e}"),
        }
    }
}

/// The keys of the accounts `db` holds itself, read with its ranges let
/// go a moment. No transfer may run meanwhile, as one would then find
/// every account here.
fn held(db: &Database) -> Vec<String> {
    let ranger = db.ranger();
    db.set_ranger(None).unwrap();
    let keys = rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap();
    db.set_ranger(ranger).unwrap();
    keys
}

/// Transfers between accounts on `db` on a thread of their own until
/// `stop`, each counted in `done` once committed, and each run while
/// `paused` is not held to count the accounts.
fn transfers(db: &Database, (stop, done, paused): Running<'_>, seed: i64) -> std::thread::JoinHandle<()> {
    let (db, stop, done, paused) = (db.clone(), Arc::clone(stop), Arc::clone(done), Arc::clone(paused));
    std::thread::spawn(move || {
        let s = db.session("APP");
        let mut n = seed;
        while !stop.load(Ordering::SeqCst) {
            let _runs = paused.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            n = n.wrapping_mul(7).wrapping_add(13).rem_euclid(ACCOUNTS);
            let to = n.wrapping_mul(3).wrapping_add(1).rem_euclid(ACCOUNTS);
            let moved = s
                .run(&format!("UPDATE T SET V = V - 1 WHERE K = {n}"))
                .and_then(|_| s.run(&format!("UPDATE T SET V = V + 1 WHERE K = {to}")))
                .and_then(|_| s.commit());
            if moved.is_ok() {
                done.fetch_add(1, Ordering::SeqCst);
            } else {
                drop(s.rollback());
            }
        }
    })
}

/// Range 1 of `writers` split at 100 into range 2 and at 150 into range
/// 3, the boundaries between moved back and forth three times over, each
/// range then holding the accounts of its keys, counted with `paused`
/// held so no transfer runs meanwhile.
fn split_and_moved(writers: &[(ComputeNode, Database)], paused: &RwLock<()>) {
    let one = &writers[0].1;
    handed(one, "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    handed(one, "ALTER RANGE 2 SPLIT AT APP.T (150) INTO RANGE 3");
    for _ in 0..3_u32 {
        for sql in [
            "ALTER RANGE 1 MOVE BOUNDARY TO APP.T (60)",
            "ALTER RANGE 2 MOVE BOUNDARY TO APP.T (180)",
            "ALTER RANGE 2 MOVE BOUNDARY TO APP.T (120)",
            "ALTER RANGE 2 MOVE BOUNDARY TO APP.T (150)",
            "ALTER RANGE 1 MOVE BOUNDARY TO APP.T (100)",
        ] {
            handed(one, sql);
        }
    }
    let counting = paused.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let each: Vec<usize> = writers.iter().map(|(_, db)| held(db).len()).collect();
    drop(counting);
    assert_eq!(each, [100, 50, 50], "each range holds the accounts of its keys");
}

/// Verifies: [EXTENSION] RULES.md D3789, D3790, D3791, D3793. Range 1's
/// writer, its database bounded, splits its keys to ranges 2 and 3, made
/// new, which take its catalog; the boundaries between are moved back and
/// forth three times over; and ranges 3 and 2 are merged back, while two
/// threads move money between accounts on range 1's writer, each refused
/// transfer rolled back. At the end range 1 holds every account again,
/// each read once, and the balances sum to what they began with.
#[test]
fn keys_are_handed_between_writers_while_transfers_run() {
    let scratch = Scratch::new("handed_links");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(7);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, _page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1, 2, 3], None));
    assert!(eventually(|| (1..=3).all(|r| pages.replayed(r).is_some())), "the three ranges are opened");
    let link_of = |n: usize| format!("127.0.0.1:{}", ports[n]);
    let writers: Vec<(ComputeNode, Database)> =
        (1..=3_u64).map(|r| linked(r, (&log_nodes, &listen, &link_of(usize::try_from(r).unwrap() + 3)), &runtime)).collect();
    let one = &writers[0].1;
    one.create_user("OPS", b"verifier").unwrap();
    one.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let values: Vec<String> = (0..ACCOUNTS).map(|k| format!("({k}, 100)")).collect();
    let s = one.session("APP");
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    handed(one, "ALTER RANGE 1 BOUND");
    let (stop, done, paused) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)), Arc::new(RwLock::new(())));
    let workers: Vec<_> = (0..2).map(|seed| transfers(one, (&stop, &done, &paused), seed)).collect();
    split_and_moved(&writers, &paused);
    handed(one, "ALTER RANGE 3 MERGE INTO RANGE 2");
    handed(one, "ALTER RANGE 2 MERGE INTO RANGE 1");
    stop.store(true, Ordering::SeqCst);
    for worker in workers {
        worker.join().unwrap();
    }
    assert!(done.load(Ordering::SeqCst) > 0, "transfers ran");
    assert_eq!(held(one).len(), usize::try_from(ACCOUNTS).unwrap(), "range 1 holds every account again");
    let all = rows(&one.session("APP"), "SELECT COUNT(*), COUNT(DISTINCT K), SUM(V) FROM T").unwrap();
    assert_eq!(all, [format!("{ACCOUNTS},{ACCOUNTS},{}", ACCOUNTS * 100)]);
    for (node, db) in &writers {
        node.stop();
        drop(db.close());
    }
    for (node, _) in &logs {
        node.stop();
    }
    pages.stop();
}
