//! A log node's groups held within its database's STORAGE.MAX_BYTES
//! (RULES.md R-TEST-1).

use std::sync::Arc;
use std::time::Duration;

use turborel::db::{OpenOptions, Standby};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::SqlState;
use turborel_replication::{Lsn, ReplicaId};
use turborel_test_support::Scratch;
use turborel_test_support::database::number;

use super::{addresses, configured, eventually, listening_at, node_ports};
use crate::cluster::client::LogClient;
use crate::cluster::logs::{LogConfig, LogNode};
use crate::settings::REPLICATION_TLS;

/// Verifies: [DESIGN] RULES.md D3425, a log node's groups under the
/// limit. Its database opened from the node's directory, as a node's is,
/// counts the group's journal as it is written. An append whose records
/// the limit leaves no room for is refused with SQLSTATE 53100, none of
/// it taken, and the group goes on taking appends that fit. Regression
/// test (R-TEST-7). The groups wrote outside the count, so a log node's
/// journals grew past its limit unseen.
#[test]
fn a_log_node_counts_its_groups_and_refuses_an_append_past_its_limit() {
    let scratch = Scratch::new("log_node_bounded");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&node_ports(1));
    let dir = scratch.path("log1");
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
    let start = db.bytes_on_disk().unwrap();
    let config = LogConfig {
        members: (ReplicaId(1), nodes.clone()),
        listen: listening_at(&nodes[&ReplicaId(1)]),
        dir,
        tick: Duration::from_millis(20),
        retain_bytes: 1 << 20,
        hold: Duration::from_secs(1),
    };
    let node = LogNode::start(&db, runtime.handle(), config).unwrap();
    let client = LogClient::new(1, &nodes, None, (Duration::from_secs(10), Duration::from_millis(20)));
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let epoch = client.claim(7, ("c1:7400", "")).unwrap();
    let small = vec![vec![1_u8; 1000]];
    let commit = || client.append((epoch, 7), &small).and_then(|(view, at)| client.sync(at[0], view)).unwrap();
    commit();
    assert!(db.bytes_on_disk().unwrap() >= start + 1000, "the journal counts as written");
    let space = db.space().unwrap();
    db.set_setting("STORAGE.MAX_BYTES", &number(space.used + space.reserve + 16_384)).unwrap();
    let full = client.append((epoch, 7), &[vec![2_u8; 65_536]]).unwrap_err();
    assert_eq!(full.state, Some(SqlState::DISK_FULL), "{full}");
    commit();
    let (_, read) = client.read(Lsn(0), 1 << 20).unwrap();
    assert_eq!(read.into_iter().map(|(_, r)| r).collect::<Vec<_>>(), [small.clone(), small].concat(), "none of it taken");
    node.stop();
}
