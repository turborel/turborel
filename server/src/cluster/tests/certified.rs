//! Log nodes over mutual TLS whose certificates bind them, and their
//! clients, to ranges (RULES.md D3590): a writer bound to a range claims
//! it and is refused another, a log node bound to a range refuses another
//! to every asker, and a node whose certificate does not bind its ranges
//! refuses to start.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Runtime;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, SqlState};
use turborel_replication::ReplicaId;
use turborel_test_support::Scratch;
use turborel_test_support::tls::{Pki, node_certificate, pki};

use super::super::bound::{RANGE_URI, own_binds};
use super::super::client::LogClient;
use super::super::logs::{LogConfig, LogNode};
use super::{configured, eventually, listening_at, node_ports};
use crate::replication::client_tls;
use crate::settings::{REPLICATION_CA, REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY};

/// The URIs that bind a certificate to `ranges`.
fn bound_to(ranges: &[u64]) -> Vec<String> {
    ranges.iter().map(|r| format!("{RANGE_URI}{r}")).collect()
}

/// A database whose links present a certificate `authority` issued as
/// `name`, bound to `ranges`, the others verified by `authority`.
fn presenting(authority: &Pki, name: &str, ranges: &[u64]) -> Database {
    let identity = node_certificate(authority, name, &bound_to(ranges));
    let at = |path: &std::path::Path| path.display().to_string();
    let (ca, chain, key) = (at(&authority.authority), at(&identity.chain), at(&identity.key));
    configured(&[(REPLICATION_CA, ca.as_str()), (REPLICATION_TLS_CERTIFICATE, chain.as_str()), (REPLICATION_TLS_KEY, key.as_str())])
}

/// Log node `me` of `nodes` on `runtime`, kept under `scratch`, its links
/// secured by `db`'s certificate.
pub(super) fn log_node(
    scratch: &Scratch,
    runtime: &Runtime,
    (me, nodes): (u32, &BTreeMap<ReplicaId, String>),
    db: Database,
) -> (LogNode, Database) {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    db.open_files(&fs, std::path::Path::new("/db"), &OpenOptions::default()).unwrap();
    let config = LogConfig {
        members: (ReplicaId(me), nodes.clone()),
        listen: listening_at(&nodes[&ReplicaId(me)]),
        dir: scratch.path(&format!("log{me}")),
        tick: Duration::from_millis(20),
        retain_bytes: 1 << 20,
        hold: Duration::from_secs(1),
    };
    (LogNode::start(&db, runtime.handle(), config).unwrap(), db)
}

/// Verifies: [EXTENSION] RULES.md D3590, D3720, D3880. Three log nodes over mutual TLS,
/// the first two of certificates naming no range and the third bound to
/// range 1. A writer whose certificate binds range 1 makes it and claims
/// it. The same certificate reading range 2 is refused with SQLCODE -104
/// and SQLSTATE 28T02, at once, by the asker's binding, a refusal that
/// ends no client's connection (D3720), and asks range 2's status, which
/// any range's writer is found by (D3880). The third node
/// refuses range 2 to an asker bound to nothing, by its own binding, and
/// answers that asker of range 1.
#[test]
fn a_certificate_bound_to_ranges_is_refused_every_other() {
    let scratch = Scratch::new("bound_certificates");
    let authority = pki("bound-certificates");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes: BTreeMap<ReplicaId, String> =
        node_ports(3).iter().zip(1_u32..).map(|(port, n)| (ReplicaId(n), format!("localhost:{port}"))).collect();
    let logs: Vec<(LogNode, Database)> = (1..=3)
        .map(|me| {
            let ranges: &[u64] = if me == 3 { &[1] } else { &[] };
            log_node(&scratch, &runtime, (me, &nodes), presenting(&authority, &format!("log{me}"), ranges))
        })
        .collect();
    let wait = (Duration::from_secs(10), Duration::from_millis(20));
    let tls = |name: &str, ranges: &[u64]| client_tls(&presenting(&authority, name, ranges)).unwrap();

    let writer = tls("writer", &[1]);
    let one = LogClient::new(1, &nodes, writer.as_ref(), wait);
    assert!(eventually(|| one.create().unwrap_or(false)), "range 1 is made by a writer bound to it");
    assert!(one.claim(7, ("c1:7400", "")).unwrap() > 0);
    let two = LogClient::new(2, &nodes, writer.as_ref(), wait);
    let refused = two.read(turborel_replication::Lsn(0), 1 << 10).unwrap_err();
    assert_eq!((refused.code, refused.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND), "{refused}");
    assert!(refused.msg.contains("the node asking"), "{refused}");
    assert!(!turborel_protocol::Failure::from(&refused).ends_connection(), "{refused}");
    let told = two.statuses();
    assert!(told.get(&1).is_some_and(|s| s.as_ref().is_ok_and(|s| !s.known)), "the writer of any range is asked (D3880): {told:?}");

    let third: BTreeMap<ReplicaId, String> = nodes.iter().filter(|(id, _)| id.0 == 3).map(|(id, a)| (*id, a.clone())).collect();
    let every = tls("every", &[]);
    let own = LogClient::new(2, &third, every.as_ref(), wait).status().unwrap_err();
    assert_eq!(own.sqlstate(), SqlState::RANGE_NOT_BOUND);
    assert!(own.msg.contains("this node's certificate"), "{own}");
    let kept = LogClient::new(1, &third, every.as_ref(), wait);
    assert!(eventually(|| kept.statuses().get(&3).is_some_and(|s| s.as_ref().is_ok_and(|s| s.known))), "node 3 holds range 1");
    for (node, _) in &logs {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D3590, D3720. A node whose certificate binds
/// it to range 1 is refused ranges 1 and 2 to keep, with SQLSTATE 28T02
/// naming range 2, and starts for range 1. One whose certificate names no
/// range starts for any, and one presenting none, REPLICATION.TLS OFF, is
/// bound to nothing.
#[test]
fn a_node_whose_certificate_does_not_bind_its_ranges_refuses_to_start() {
    let authority = pki("bound-own");
    let bound = presenting(&authority, "one", &[1]);
    let refused = own_binds(&bound, &[1, 2]).unwrap_err();
    assert_eq!((refused.code, refused.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND));
    assert!(refused.msg.contains("range 2"), "{refused}");
    own_binds(&bound, &[1]).unwrap();
    own_binds(&presenting(&authority, "every", &[]), &[1, 2, 3]).unwrap();
    own_binds(&configured(&[(crate::settings::REPLICATION_TLS, "OFF")]), &[4]).unwrap();
}
