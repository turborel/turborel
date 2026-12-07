//! Unit tests of the cluster's nodes in one process (RULES.md R-TEST-1):
//! a node's settings read, and three log nodes over TCP serving a client
//! as one is stopped and started again. Each node in its own process,
//! killed, runs in `turboreld/test/cluster.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Runtime;
use turborel::backup::seed::RecoveryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::diagnostics::Diagnostics;
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Code;
use turborel::value::{Decimal, Value};
use turborel_replication::{Lsn, ReplicaId};
use turborel_test_support::Scratch;

mod apart;
mod bounded;
mod certified;
mod closed;
mod constrained;
mod copied;
mod derived;
mod drops;
mod early;
mod emptied;
mod ended;
mod follow;
mod handed;
mod lost;
mod nodes;
mod ranged;
mod ranged_default;
mod ranged_failover;
mod ranged_followed;
mod ranged_linked;
mod ranges;
mod restarted;
mod restored;
mod roled;
mod seeded;
mod shared;
mod shown;
mod simulated;
mod spanned;
mod spoken;
mod standby;
mod storage;
mod swept;
mod tuned;
mod views;

use super::client::LogClient;
use super::logs::{LogConfig, LogNode};
use super::{Role, log_config, ranges, role};
use crate::settings::cluster::{
    CERTIFICATES, DROP_RANGES, LOG_NODES, NODE, OPEN, RANGE_KEEP_SECONDS, RANGES, ROLE, SEED_ARCHIVE, SEED_BACKUP, SEED_UNTIL_LSN,
    SEED_UNTIL_POINT, SEED_UNTIL_TIME,
};
use crate::settings::{self, REPLICATION_TLS};

/// `s` as a value, a whole number if it is one and otherwise text.
fn value(s: &str) -> Value {
    s.parse::<i128>().map_or_else(|_| Value::Char(s.into()), |n| Value::Exact(Decimal::new(n, 0)))
}

/// A database with the node's settings declared, CLUSTER.CERTIFICATES
/// OPEN, as the tests of other matters take certificates naming no role
/// and plain links (RULES.md D3760), and `given` set.
pub(super) fn configured(given: &[(&str, &str)]) -> Database {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    settings::declare(&db).unwrap();
    db.set_setting(CERTIFICATES, &Value::Char(OPEN.into())).unwrap();
    for (name, text) in given {
        // A text setting given digits takes them as text.
        db.set_setting(name, &value(text)).or_else(|_| db.set_setting(name, &Value::Char((*text).into()))).unwrap();
    }
    db
}

/// Verifies: [EXTENSION] RULES.md D3600, D3603, D3606. FOLLOWER is a
/// role. A page node's configuration takes a seed only with a backup
/// named, and refuses a range both kept and dropped.
#[test]
fn a_follower_seed_and_drop_are_what_the_settings_say() {
    assert_eq!(role(&configured(&[(ROLE, "FOLLOWER")])), Role::Follower);
    assert_eq!(super::seed_of(&configured(&[(SEED_ARCHIVE, "dir:/a")])).unwrap(), None);
    let seed = super::seed_of(&configured(&[(SEED_BACKUP, "dir:/b"), (SEED_ARCHIVE, "dir:/a")])).unwrap().unwrap();
    assert_eq!((seed.backup.as_str(), seed.archive.as_deref(), &seed.until), ("dir:/b", Some("dir:/a"), &RecoveryTarget::End));
    let both = configured(&[(RANGES, "1,2"), (DROP_RANGES, "2")]);
    assert_eq!(super::pages_config(&both).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(super::dropped_ranges(&both).unwrap(), [2]);
}

/// Verifies: [EXTENSION] RULES.md D3733. CLUSTER.RANGE_KEEP_SECONDS names
/// each range's own keep, spaces apart, none when empty. A part that is no
/// range from 1, =, and seconds from 1, or a range named twice, is
/// refused, and a page node's configuration with it.
#[test]
fn each_ranges_keep_is_what_the_setting_says() {
    assert!(super::range_keeps(&configured(&[])).unwrap().is_empty());
    let keeps = super::range_keeps(&configured(&[(RANGE_KEEP_SECONDS, " 2=3600, 5 = 1 ")])).unwrap();
    assert_eq!(keeps.into_iter().collect::<Vec<_>>(), [(2, 3600), (5, 1)]);
    for wrong in ["2", "0=5", "2=0", "x=5", "2=x", "2=1,2=3", "2=4294967296"] {
        let db = configured(&[(RANGE_KEEP_SECONDS, wrong)]);
        assert_eq!(super::range_keeps(&db).unwrap_err().code, Code::Api, "{wrong}");
        assert_eq!(super::pages_config(&db).err().map(|e| e.code), Some(Code::Api), "{wrong}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3730. A copy's directory names a range
/// when it is a range's path, `range` and a number from 1 beside range 1's
/// own, and no range otherwise, so that copy is refused as before.
#[test]
fn a_copy_names_a_range_by_its_path() {
    use super::pages_target::copied_range;
    use std::path::Path;
    assert_eq!(copied_range(Path::new("/turborel/range7")), Some(7));
    assert_eq!(copied_range(&super::pages::range_path(1).with_file_name("range12")), Some(12));
    for other in
        ["/turborel/range0", "/turborel/range07", "/turborel/copies/monday", "/turborel/range7/x", "/elsewhere/range7", "/turborel/rangex"]
    {
        assert_eq!(copied_range(Path::new(other)), None, "{other}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3608. A seed stops where one of
/// CLUSTER.SEED_UNTIL_TIME, CLUSTER.SEED_UNTIL_LSN and
/// CLUSTER.SEED_UNTIL_POINT says, read as `turboreld --restore` reads
/// `--until-time`, `--until-lsn` and `--until-point`: a time of UTC unless
/// it writes its zone, a position, and a point's name in capitals. Two
/// set, a time that is no timestamp, or a time or a point with no archive
/// is refused.
#[test]
fn a_seed_stops_where_its_settings_say() {
    let until = |given: &[(&str, &str)]| {
        let mut all = vec![(SEED_BACKUP, "dir:/b"), (SEED_ARCHIVE, "dir:/a")];
        all.extend_from_slice(given);
        super::seed_of(&configured(&all)).map(|seed| seed.map(|seed| seed.until))
    };
    let noon = 1_767_268_800_000_000_i64;
    assert_eq!(until(&[(SEED_UNTIL_TIME, "2026-01-01 12:00:00")]).unwrap(), Some(RecoveryTarget::Time(noon)));
    assert_eq!(until(&[(SEED_UNTIL_TIME, "2026-01-01 13:00:00+01:00")]).unwrap(), Some(RecoveryTarget::Time(noon)));
    assert_eq!(until(&[(SEED_UNTIL_LSN, "42")]).unwrap(), Some(RecoveryTarget::Position(Lsn(42))));
    assert_eq!(until(&[(SEED_UNTIL_POINT, "before_load")]).unwrap(), Some(RecoveryTarget::Point("BEFORE_LOAD".into())));
    let refused = |result: turborel::error::Result<Option<RecoveryTarget>>| result.err().map(|e| e.code);
    assert_eq!(refused(until(&[(SEED_UNTIL_LSN, "42"), (SEED_UNTIL_POINT, "p")])), Some(Code::Api), "two set");
    assert_eq!(refused(until(&[(SEED_UNTIL_TIME, "noon")])), Some(Code::Api), "no timestamp");
    let no_archive = configured(&[(SEED_BACKUP, "dir:/b"), (SEED_UNTIL_POINT, "p")]);
    assert_eq!(super::seed_of(&no_archive).err().map(|e| e.code), Some(Code::Api), "a point with no archive");
    let lsn_alone = configured(&[(SEED_BACKUP, "dir:/b"), (SEED_UNTIL_LSN, "7")]);
    assert_eq!(super::seed_of(&lsn_alone).unwrap().map(|seed| seed.until), Some(RecoveryTarget::Position(Lsn(7))));
}

/// Verifies: [EXTENSION] RULES.md D3104. CLUSTER.ROLE gives the node its
/// role, NONE by default. CLUSTER.RANGES names ranges from 1, a range
/// named twice once, and one not a number from 1 is refused. A log node
/// must be one of CLUSTER.LOG_NODES, and listens at its own address there.
#[test]
fn a_node_is_what_its_settings_say() {
    assert_eq!(role(&configured(&[])), Role::None);
    assert_eq!(role(&configured(&[(ROLE, "LOG")])), Role::Log);
    assert_eq!(role(&configured(&[(ROLE, "PAGES")])), Role::Pages);
    assert_eq!(role(&configured(&[(ROLE, "COMPUTE")])), Role::Compute);
    assert_eq!(ranges(&configured(&[(RANGES, " 2, 1 ,2")])).unwrap(), [2, 1]);
    for wrong in ["0", "x", " , "] {
        assert_eq!(ranges(&configured(&[(RANGES, wrong)])).unwrap_err().code, Code::Api, "{wrong}");
    }
    let nodes = "1=localhost:7441,2=localhost:7442";
    let dir = std::path::Path::new("/n");
    assert_eq!(log_config(&configured(&[(LOG_NODES, nodes), (NODE, "3")]), dir).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(log_config(&configured(&[(NODE, "1")]), dir).err().map(|e| e.code), Some(Code::Api));
    let config = log_config(&configured(&[(LOG_NODES, nodes), (NODE, "2")]), dir).unwrap();
    assert_eq!(config.listen, "localhost:7442");
    assert_eq!(config.members.0, ReplicaId(2));
}

/// Ports for `count` nodes, each held until its node is about to listen
/// (RULES.md D3230). A node's address is fixed before it starts, as the
/// others name it, so it cannot be a port the system chooses as it listens.
pub(super) fn node_ports(count: usize) -> Vec<u16> {
    turborel_test_support::ports::ports(count)
}

/// The address `address`, its port let go for a node about to listen there.
pub(super) fn listening_at(address: &str) -> String {
    if let Some(port) = address.rsplit(':').next().and_then(|p| p.parse().ok()) {
        turborel_test_support::ports::release(port);
    }
    address.to_owned()
}

/// Three log nodes' addresses, by number.
pub(super) fn addresses(ports: &[u16]) -> BTreeMap<ReplicaId, String> {
    ports.iter().zip(1_u32..).map(|(port, n)| (ReplicaId(n), format!("127.0.0.1:{port}"))).collect()
}

/// The tick of the log nodes the tests of the log service alone start,
/// whose waits are counted in it.
const LOG_TICK: Duration = Duration::from_millis(20);

/// Log node `me` of `nodes`, kept under `scratch`, on `runtime`, its tick
/// `LOG_TICK`.
pub(super) fn log_node(scratch: &Scratch, runtime: &Runtime, (me, nodes): (u32, &BTreeMap<ReplicaId, String>)) -> (LogNode, Database) {
    log_node_telling(scratch, runtime, (me, nodes), None)
}

/// Log node `me` as `log_node` makes it, telling its events to `sink` if
/// one is given.
pub(super) fn log_node_telling(
    scratch: &Scratch,
    runtime: &Runtime,
    (me, nodes): (u32, &BTreeMap<ReplicaId, String>),
    sink: Option<Box<dyn Diagnostics>>,
) -> (LogNode, Database) {
    log_node_ticking(scratch, runtime, (me, nodes), (LOG_TICK, sink))
}

/// Log node `me` as `log_node` makes it, its tick `tick`, telling its
/// events to `sink` if one is given.
pub(super) fn log_node_ticking(
    scratch: &Scratch,
    runtime: &Runtime,
    (me, nodes): (u32, &BTreeMap<ReplicaId, String>),
    (tick, sink): (Duration, Option<Box<dyn Diagnostics>>),
) -> (LogNode, Database) {
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    if let Some(sink) = sink {
        db.set_diagnostics(sink).unwrap();
    }
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    db.open_files(&fs, std::path::Path::new("/db"), &OpenOptions::default()).unwrap();
    let config = LogConfig {
        members: (ReplicaId(me), nodes.clone()),
        listen: listening_at(&nodes[&ReplicaId(me)]),
        dir: scratch.path(&format!("log{me}")),
        tick,
        retain_bytes: 1 << 20,
        hold: Duration::from_secs(1),
    };
    (LogNode::start(&db, runtime.handle(), config).unwrap(), db)
}

/// Whether `done` comes true within 30 seconds.
pub(super) fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(30) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// Verifies: [EXTENSION] RULES.md D3100, D3101, D3103, D3105. Three log
/// nodes over TCP make a range's group at a client's asking, and serve its
/// writer: its claim, its appends, synced, and the records read back
/// without the claim. With the primary stopped, another serves, every
/// record synced still there, and the writer goes on. A second writer's
/// claim fences the first. The node stopped, started again from its
/// directory, holds the group again and catches up.
#[test]
fn three_log_nodes_serve_a_writer_through_a_failure() {
    let scratch = Scratch::new("three_log_nodes");
    // Two I/O threads on purpose, for every node: a race between links
    // and the work of a node shows here first, as a link that opened a
    // group before its creation did (RULES.md D3103).
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&node_ports(3));
    let mut running: Vec<Option<(LogNode, Database)>> = (1..=3).map(|me| Some(log_node(&scratch, &runtime, (me, &nodes)))).collect();
    let client = LogClient::new(1, &nodes, None, (Duration::from_secs(10), Duration::from_millis(20)));
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let epoch = client.claim(7, ("c1:7400", "")).unwrap();
    let records: Vec<Vec<u8>> = (0_u8..10).map(|n| vec![n; 100]).collect();
    let (view, positions) = client.append((epoch, 7), &records).unwrap();
    client.sync(*positions.last().unwrap(), view).unwrap();
    let (_, read) = client.read(Lsn(0), 1 << 20).unwrap();
    assert_eq!(read.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(), records);
    assert_eq!(client.status().unwrap().leader, "c1:7400");

    let primary = (0..3).find(|n| running[*n].as_ref().is_some_and(|(node, _)| node.status(1).is_some_and(|s| s.serving))).unwrap();
    let (stopped, _db) = running[primary].take().unwrap();
    stopped.stop();
    drop(stopped);
    let more = vec![b"after".to_vec()];
    assert!(
        eventually(|| client.append((epoch, 7), &more).and_then(|(then, at)| client.sync(at[0], then)).is_ok()),
        "another serves the writer"
    );
    let (_, survived) = client.read(Lsn(0), 1 << 20).unwrap();
    assert_eq!(survived.len(), 11, "every record synced survives");

    let second = client.claim(8, ("c2:7400", "")).unwrap();
    assert!(second > epoch);
    let fenced = client.append((epoch, 7), &more).unwrap_err();
    assert!(fenced.msg.contains("fenced"), "{fenced}");

    let me = u32::try_from(primary + 1).unwrap();
    running[primary] = Some(log_node(&scratch, &runtime, (me, &nodes)));
    let back = &running[primary].as_ref().unwrap().0;
    assert_eq!(back.groups(), [1]);
    assert!(eventually(|| back.status(1).is_some_and(|s| s.epoch == second)), "it catches up");
    for (node, _) in running.iter().flatten() {
        node.stop();
    }
}
