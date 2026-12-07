//! How fast a node catches up on a range's log, by the bytes of records
//! it asks the log nodes for in one request (CLUSTER.REQUEST_BYTES,
//! RULES.md D3922). Three log nodes run in this process over loopback
//! TCP, a writer appends records to a range's group, and a reader then
//! reads the whole log again from its first position, one request after
//! another, as a page node, a compute node or a follower catching up
//! does. Each request asks for one size of those swept, and each sweep
//! runs once over the links as they are and once over links each way
//! delayed by a proxy (`delayed.rs`), as between machines apart. So the
//! rates of one delay compare the sizes, and those of two delays show
//! what a request's round trip costs.
//!
//! The benchmarks of `bench/` are targets of the core crate, which depends
//! on nothing (RULES.md D3). So one that needs the server is an example of
//! the server's crate, run on the same harness (RULES.md R-BENCH-1) by
//! `cargo xtask bench catchup`. `TURBOREL_CATCHUP_MIB` sets the log's size,
//! 64 MiB by default, and `TURBOREL_CATCHUP_DELAYS_MS` the delays each
//! way, by commas, `0,1,25` by default.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::print_stdout,
    missing_docs,
    reason = "benchmark code: a failure ends the run (RULES.md R-DEV-3)"
)]

// The harness's own modules sit beside it, in `bench/harness/`.
#[path = "../../../bench/"]
mod benches {
    pub mod harness;
}
mod delayed;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use benches::harness::{self, Bench, Case};
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::value::Value;
use turborel_replication::{Lsn, ReplicaId};
use turborel_server::cluster::client::LogClient;
use turborel_server::cluster::logs::{LogConfig, LogNode};
use turborel_server::settings::cluster::{CERTIFICATES, OPEN};
use turborel_server::settings::{self, REPLICATION_TLS};

/// The log's size in MiB, if set.
const MIB_VAR: &str = "TURBOREL_CATCHUP_MIB";
/// The delays each way in milliseconds, by commas, if set.
const DELAYS_VAR: &str = "TURBOREL_CATCHUP_DELAYS_MS";
/// The log's size by default, in MiB.
const DEFAULT_MIB: usize = 64;
/// The delays by default: none, a link within a building, and one
/// between cities.
const DEFAULT_DELAYS: &str = "0,1,25";
/// The bytes of each record, about a transaction's of a few rows.
const RECORD: usize = 4096;
/// The records of one append.
const APPENDED: usize = 256;
/// The sizes swept, 256 KiB to 16 MiB, each twice the last.
const SIZES: [u32; 7] = [256 << 10, 512 << 10, 1 << 20, 2 << 20, 4 << 20, 8 << 20, 16 << 20];
/// The time between the log nodes' ticks, the default's.
const TICK: Duration = Duration::from_millis(100);
/// How long a request is asked again.
const WAIT: Duration = Duration::from_secs(30);

fn main() {
    let mib: usize = std::env::var(MIB_VAR).map_or(DEFAULT_MIB, |m| m.parse().unwrap());
    let delays: Vec<u64> =
        std::env::var(DELAYS_VAR).unwrap_or_else(|_| DEFAULT_DELAYS.into()).split(',').map(|d| d.parse().unwrap()).collect();
    let bench = Bench::new("catchup");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(3);
    let running: Vec<(LogNode, Database)> = nodes.keys().map(|me| log_node(&bench, runtime.handle(), (*me, &nodes))).collect();
    let writer = LogClient::new(1, &nodes, None, (WAIT, TICK));
    let began = Instant::now();
    while !writer.create().unwrap_or(false) {
        assert!(began.elapsed() < WAIT, "the group is made");
        std::thread::sleep(TICK);
    }
    let last = filled(&writer, mib << 20);
    harness::note(&format!("{mib} MiB of {RECORD}-byte records through position {}", last.0));
    for delay in delays {
        let proxies = delayed::Proxies::over(&nodes, Duration::from_millis(delay));
        let reader = LogClient::new(1, &proxies.addresses(), None, (WAIT, TICK));
        for size in SIZES {
            let case = Case::new(format!("read {delay} ms each way, {} KiB asked", size >> 10_u32), "MiB").bytes(1 << 20_u32);
            bench.measure(case, || (caught_up(&reader, size, last) >> 20_u32) as u64);
        }
    }
    for (node, _) in &running {
        node.stop();
    }
}

/// Three free loopback addresses, by number.
fn addresses(count: u32) -> BTreeMap<ReplicaId, String> {
    let listeners: Vec<TcpListener> = (0..count).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    (1..=count).zip(&listeners).map(|(n, l)| (ReplicaId(n), l.local_addr().unwrap().to_string())).collect()
}

/// Log node `me` of `nodes`, its log under the benchmark's directory, its
/// links plain.
fn log_node(
    bench: &Bench,
    runtime: &tokio::runtime::Handle,
    (me, nodes): (ReplicaId, &BTreeMap<ReplicaId, String>),
) -> (LogNode, Database) {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    settings::declare(&db).unwrap();
    db.set_setting(CERTIFICATES, &Value::Char(OPEN.into())).unwrap();
    db.set_setting(REPLICATION_TLS, &Value::Char("OFF".into())).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    db.open_files(&fs, std::path::Path::new("/db"), &OpenOptions::default()).unwrap();
    let config = LogConfig {
        members: (me, nodes.clone()),
        listen: nodes[&me].clone(),
        dir: bench.path(&format!("log{}", me.0)),
        tick: TICK,
        retain_bytes: u64::MAX,
        hold: WAIT / 2,
    };
    (LogNode::start(&db, runtime, config).unwrap(), db)
}

/// Appends `bytes` of records as one writer, synced. The last position.
fn filled(writer: &LogClient, bytes: usize) -> Lsn {
    let epoch = writer.claim(7, ("bench:1", "")).unwrap();
    let records: Vec<Vec<u8>> = (0..APPENDED).map(|n| vec![n as u8; RECORD]).collect();
    let mut last = Lsn(0);
    for _ in 0..bytes.div_ceil(RECORD * APPENDED) {
        let (view, at) = writer.append((epoch, 7), &records).unwrap();
        last = *at.last().unwrap();
        writer.sync(last, view).unwrap();
    }
    last
}

/// Reads the log from its first position through `last`, asking for
/// `size` bytes at a time. The bytes read.
fn caught_up(reader: &LogClient, size: u32, last: Lsn) -> usize {
    let (mut next, mut bytes) = (Lsn(1), 0_usize);
    while next <= last {
        let (_, records) = reader.read(next, size).unwrap();
        let (at, _) = records.last().expect("records up to the last position");
        next = Lsn(at.0 + 1);
        bytes += records.iter().map(|(_, r)| r.len()).sum::<usize>();
    }
    bytes
}
