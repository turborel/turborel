//! A cluster CLOSED to certificates naming no role, the default (RULES.md
//! D3760, D3761), doing what an OPEN one does: any node finds the writer of
//! a range its certificate does not bind, to send a client on to it
//! (D3880), a standby that took its range serves a client naming it and
//! every node sends one there (D4100), a page node seeds a range from a
//! backup (D3881), and a page node claims a range its writer ordered
//! restored, and no other (D3750).

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use turborel::backup::DirectoryTarget;
use turborel::backup::seed::RecoveryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel_client::connection::{Connection, Trust};
use turborel_client::settings::Settings;
use turborel_client::told::Offer;
use turborel_replication::service::{Answer, Refusal, Request};
use turborel_replication::{Lsn, ReplicaId};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::server::{Running, start};
use turborel_test_support::tls::{Pki, pki};

use super::super::client::LogClient;
use super::super::compute::{ComputeConfig, ComputeNode};
use super::super::follower::{FollowConfig, FollowerNode};
use super::super::logs::LogNode;
use super::super::pages::{PageNode, PagesConfig, RangeSeed};
use super::super::roles::ordered;
use super::super::routing::writer_of;
use super::super::stores::RangeStores;
use super::certified::log_node;
use super::nodes::compute_config;
use super::roled::{answer, presenting};
use super::seeded::source;
use super::{eventually, listening_at, node_ports};
use crate::replication::client_tls;
use crate::settings::PORT;
use crate::settings::cluster::{CLOSED, LOG_NODES, RANGES, ROLE};

/// The tick of the nodes.
const TICK: Duration = Duration::from_millis(20);
/// A page node's certificate of range 1.
const PAGES_ONE: [&str; 2] = ["turborel:role:pages", "turborel:range:1"];

/// Three log nodes on `runtime`, CLOSED, each of a certificate of role
/// log `authority` issued, and their addresses.
pub(super) fn closed_logs(
    scratch: &Scratch,
    runtime: &tokio::runtime::Runtime,
    authority: &Pki,
) -> (Vec<LogNode>, BTreeMap<ReplicaId, String>) {
    let nodes: BTreeMap<ReplicaId, String> =
        node_ports(3).iter().zip(1_u32..).map(|(port, n)| (ReplicaId(n), format!("localhost:{port}"))).collect();
    let logs = (1..=3_u32)
        .map(|me| log_node(scratch, runtime, (me, &nodes), presenting(authority, &format!("log{me}"), &["turborel:role:log"], CLOSED)).0)
        .collect();
    (logs, nodes)
}

/// A log client of `range` over `nodes` presenting `authority`'s
/// certificate naming `uris`, CLOSED.
fn client(authority: &Pki, range: u64, nodes: &BTreeMap<ReplicaId, String>, uris: &[&str]) -> LogClient {
    let tls = client_tls(&presenting(authority, "client", uris, CLOSED)).unwrap();
    LogClient::new(range, nodes, tls.as_ref(), (Duration::from_secs(10), TICK))
}

/// Verifies: [EXTENSION] RULES.md D3610, D3880. Three log nodes CLOSED,
/// range 1 made by a page node's certificate and claimed by a compute
/// node's of range 1 at `compute1:7400`. A compute node of range 3, its
/// certificate of role compute bound to range 3 alone, finds range 1's
/// writer at that address, the one a client naming range 1 is sent on to
/// with SQLSTATE 08T03. So does a follower of range 3 of its own
/// certificate, a page node whose certificate binds range 3 alone, and a
/// log node. What must stay refused stays so. The compute node of range 3 is
/// refused a read of range 1's log and an append under the writer's claim,
/// whose epoch and nonce STATUS told it, and, CLOSED, a compute node's
/// certificate naming no range, and one naming no role, are refused the
/// writer of range 1.
///
/// Regression test (R-TEST-7). STATUS was bound to the asker's ranges, so
/// a compute node CLOSED was refused range 1's writer, and the client
/// naming range 1 was refused rather than sent on.
#[test]
fn a_closed_node_finds_the_writer_of_a_range_it_is_not_bound_to() {
    let scratch = Scratch::new("closed_writer");
    let authority = pki("closed-writer");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let making = client(&authority, 1, &nodes, &["turborel:role:pages"]);
    assert!(eventually(|| making.create().unwrap_or(false)), "range 1 is made");
    let writer = client(&authority, 1, &nodes, &["turborel:role:compute", "turborel:range:1"]);
    assert!(writer.claim(7, ("compute1:7400", "")).unwrap() > 0, "a compute node claims range 1");
    let named: Vec<String> = nodes.iter().map(|(id, at)| format!("{}={at}", id.0)).collect();
    let listed = named.join(",");
    for (role, uris) in [
        ("COMPUTE", &["turborel:role:compute", "turborel:range:3"][..]),
        ("FOLLOWER", &["turborel:role:follower", "turborel:range:3"][..]),
        ("PAGES", &["turborel:role:pages", "turborel:range:3"][..]),
        ("LOG", &["turborel:role:log"][..]),
    ] {
        let db = presenting(&authority, "asker", uris, CLOSED);
        for (name, value) in [(ROLE, role), (RANGES, "3"), (LOG_NODES, listed.as_str())] {
            db.set_setting(name, &turborel::value::Value::Char(value.into())).unwrap();
        }
        assert_eq!(writer_of(&db, 1).unwrap(), Some("compute1:7400".to_owned()), "a {role} node finds range 1's writer");
    }
    let other = client(&authority, 1, &nodes, &["turborel:role:compute", "turborel:range:3"]);
    let read = other.read(Lsn(0), 1 << 10).unwrap_err();
    assert!(read.msg.contains("other ranges than range 1"), "{read}");
    let append = other.append((status_of(&writer).epoch, status_of(&writer).nonce), &[b"forged".to_vec()]).unwrap_err();
    assert!(append.msg.contains("other ranges than range 1"), "the writer's nonce opens no append: {append}");
    for (uris, why) in [(&["turborel:role:compute"][..], "binds no range"), (&["turborel:range:3"][..], "names no role")] {
        let db = presenting(&authority, "unfit", uris, CLOSED);
        for (name, value) in [(ROLE, "COMPUTE"), (RANGES, "3"), (LOG_NODES, listed.as_str())] {
            db.set_setting(name, &turborel::value::Value::Char(value.into())).unwrap();
        }
        let refused = writer_of(&db, 1).unwrap_err();
        assert!(refused.msg.contains(why), "{refused}");
    }
    for node in &logs {
        node.stop();
    }
}

/// A database presenting `authority`'s certificate as `name`, naming
/// `uris`, CLOSED, its settings making it a node of `role` of `ranges`
/// over the log nodes `nodes`.
fn closed_node(
    authority: &Pki,
    (name, uris): (&str, &[&str]),
    (role, ranges): (&str, &str),
    nodes: &BTreeMap<ReplicaId, String>,
) -> Database {
    let db = presenting(authority, name, uris, CLOSED);
    let listed: Vec<String> = nodes.iter().map(|(id, at)| format!("{}={at}", id.0)).collect();
    for (setting, value) in [(ROLE, role), (RANGES, ranges), (LOG_NODES, listed.join(",").as_str())] {
        db.set_setting(setting, &turborel::value::Value::Char(value.into())).unwrap();
    }
    db
}

/// A server of `db` listening at 127.0.0.1:`port`, and that address.
fn served(db: &Database, port: u16) -> (Running, String) {
    let address = listening_at(&format!("127.0.0.1:{port}"));
    let running = start(db, &[(PORT, i128::from(port))]);
    assert_eq!(running.address.port(), port, "the server listens where its claim tells clients");
    (running, address)
}

/// What a client naming range 1, connected to `address`, does: the
/// SQLSTATE of its refusal or of its statement's failure, with the address
/// a refusal sends it to, or none if it is served and commits row `n` into
/// APP.L there.
fn named(address: &str, n: i64) -> Option<(String, Option<String>)> {
    let stream = TcpStream::connect(address).unwrap();
    let mut served = match Connection::open_offering(stream, ("APP", &mut Trust), Offer::default().range(1)) {
        Ok(served) => served,
        Err(refused) => return Some((refused.sqlstate.clone(), refused.diagnostics.as_ref().and_then(|told| told.detail.clone()))),
    };
    let committed = served.query(&format!("INSERT INTO L VALUES ({n})")).and_then(|_| served.query("COMMIT"));
    committed.err().map(|failed| (failed.sqlstate, None))
}

/// A client naming range 1 told `address` alone commits row `n` into
/// APP.L, sent on to the range's writer as the node at `address` says.
fn sent_on(address: &str, n: i64) {
    let settings = Settings::from_uri(&format!("turborel://APP@{address}/?range=1&tls_mode=disable")).unwrap();
    let mut served = settings.connect().unwrap();
    served.query(&format!("INSERT INTO L VALUES ({n})")).unwrap();
    served.query("COMMIT").unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3610, D3743, D4100, D4103. Three log
/// nodes and a page node CLOSED, a compute node A writing range 1, a
/// standby follower S of range 1 whose certificate names the roles
/// follower and compute, and a compute node C3 of range 3, each serving
/// clients at the address its claim would tell, its SERVER.PORT set on
/// it. A's port never reaches S by the range's log, so S listens at its
/// own. A client naming range 1 told C3 is sent
/// on to A and served there, and so is one told S, which S refuses with
/// SQLSTATE 08T03 naming A. A is lost: its node and its server stop. S
/// takes the range, and from then on serves a client naming range 1
/// itself, and C3 sends one on to S, which serves it. Each commits a row,
/// and S holds every row.
///
/// Regression test (R-TEST-7). A node decided whether it wrote a range by
/// the role its settings started it in, so a standby that took its range
/// still answered as a follower does, sending a client naming the range
/// to the range's writer, itself, until the client's sends were spent.
/// Regression test (R-TEST-7). SERVER.PORT was the database's, so A's was
/// logged and replayed on S, whose server then could not listen, its port
/// taken by A.
#[test]
fn a_standby_that_took_its_range_serves_a_client_naming_it() {
    let scratch = Scratch::new("closed_standby");
    let authority = pki("closed-standby");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let ports = node_ports(4);
    let listen = listening_at(&format!("localhost:{}", ports[0]));
    let pages = closed_page_node(&scratch, runtime.handle(), &authority, (&listen, &nodes), None);
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is opened: {:?}", pages.failure(1));
    let config = |port: u16| ComputeConfig { address: format!("127.0.0.1:{port}"), ..compute_config(1, &nodes, &listen) };

    let a_db = closed_node(&authority, ("writer", &["turborel:role:compute", "turborel:range:1"]), ("COMPUTE", "1"), &nodes);
    let a = ComputeNode::start(&a_db, &config(ports[1])).unwrap();
    a_db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE L (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let (a_server, a_at) = served(&a_db, ports[1]);
    let standing_by = ["turborel:role:follower", "turborel:role:compute", "turborel:range:1"];
    let s_db = closed_node(&authority, ("standby", &standing_by), ("FOLLOWER", "1"), &nodes);
    let follow = FollowConfig { listen: None, standby: true };
    let s = FollowerNode::start(&s_db, &config(ports[2]), (&follow, Some(runtime.handle()))).unwrap();
    let (s_server, s_at) = served(&s_db, ports[2]);
    let c3_db = closed_node(&authority, ("other", &["turborel:role:compute", "turborel:range:3"]), ("COMPUTE", "3"), &nodes);
    let (c3_server, c3_at) = served(&c3_db, ports[3]);

    sent_on(&c3_at, 1);
    assert_eq!(rows(&a_db.session("APP"), "SELECT N FROM L").unwrap(), ["1"], "C3 sends the client on to A");
    assert_eq!(named(&s_at, 0), Some(("08T03".to_owned(), Some(a_at.clone()))), "S, standing by, sends the client on to A");
    assert!(s.epoch().is_none(), "S stands by while A is heard");

    a.stop();
    a_server.stop();
    assert!(eventually(|| s.epoch().is_some()), "S takes range 1");
    let mut told = None;
    assert!(
        eventually(|| {
            told = named(&s_at, 2);
            told.is_none()
        }),
        "S serves a client naming range 1: {told:?}"
    );
    sent_on(&c3_at, 3);
    assert_eq!(rows(&s_db.session("APP"), "SELECT N FROM L ORDER BY N").unwrap(), ["1", "2", "3"], "S takes the writes");

    c3_server.stop();
    s_server.stop();
    s.stop();
    drop(s_db.close());
    drop(a_db.close());
    pages.stop();
    for node in &logs {
        node.stop();
    }
}

/// A page node keeping range 1 at `listen` over the log nodes `nodes`,
/// CLOSED, its certificate of role pages bound to range 1, the range made
/// new seeded as `seed` says, if it says.
fn closed_page_node(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    authority: &Pki,
    (listen, nodes): (&str, &BTreeMap<ReplicaId, String>),
    seed: Option<RangeSeed>,
) -> PageNode {
    let page_db = presenting(authority, "pages", &PAGES_ONE, CLOSED);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    page_db.open_files(&fs, std::path::Path::new("/pages"), &OpenOptions::default()).unwrap();
    let store = Arc::new(RangeStores::new(Arc::new(DirectoryTarget::new("store", &scratch.path("store")).unwrap()), "store"));
    let config = PagesConfig {
        listen: listen.to_owned(),
        ranges: vec![1],
        log_nodes: nodes.clone(),
        tick: TICK,
        log_wait: Duration::from_secs(10),
        keep_seconds: 3600,
        cache_bytes: 16 << 20,
        request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        seed,
        records: None,
    };
    PageNode::start(&page_db, runtime, store, config).unwrap()
}

/// The status of the range `client` asks of.
fn status_of(client: &LogClient) -> turborel_replication::service::Status {
    client.status().unwrap()
}

/// Whether `answer` is a refusal saying `why`.
fn refused(answer: &Answer, why: &str) -> bool {
    matches!(answer, Answer::Refused(Refusal::Unbound(said)) if said.contains(why))
}

/// Asserts a seed's claim of range 1, a page node's, is refused as the
/// range is claimed already. Each log node refuses it so, or refers it to
/// the primary as a backup not yet given the writer's claim does, or a node
/// between views, since only a primary claims (RULES.md D3101). The
/// primary, found as a client finds it, holds the claim in force and
/// refuses it so (RULES.md D3881).
fn seed_claim_refused(authority: &Pki, nodes: &BTreeMap<ReplicaId, String>) {
    let claim = Request::Claim { group: 1, nonce: 9, address: String::new(), link: String::new() };
    for log in nodes.values() {
        let answered = answer(authority, log, &PAGES_ONE, &claim);
        let referred = matches!(answered, Answer::Refused(Refusal::NotPrimary(_)));
        assert!(referred || refused(&answered, "range 1 is claimed already"), "{answered:?}");
    }
    let primary = client(authority, 1, nodes, &PAGES_ONE).claim(9, ("", "")).unwrap_err();
    assert!(primary.msg.contains("range 1 is claimed already"), "{primary}");
}

/// Verifies: [EXTENSION] RULES.md D3600, D3881. Three log nodes and a page
/// node CLOSED, the page node's certificate of role pages bound to range
/// 1, and a seed given. The page node claims range 1 as its seed, appends
/// the restore's records and opens the range, which holds every row of
/// the backup and the archive. A compute node of range 1 then claims it.
/// The page node's certificate is refused a claim of range 1 now, as a
/// writer has claimed it, by the primary and by each log node given that
/// claim, a backup not yet given it referring the claim to the primary.
/// Each log node refuses an append under the writer's claim, its nonce
/// told by STATUS, as no seed took that claim.
///
/// Regression test (R-TEST-7). CLAIM, APPEND and SYNC were a compute
/// node's alone, so a page node's seed was refused its claim, the range
/// stayed WAITING, and its compute node never opened it.
#[test]
fn a_closed_page_node_seeds_a_range_and_claims_no_other() {
    let scratch = Scratch::new("closed_seed");
    let (backup, archive) = source(&scratch);
    let authority = pki("closed-seed");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let listen = listening_at(&format!("localhost:{}", node_ports(1)[0]));
    let seed = RangeSeed { backup, archive: Some(archive), until: RecoveryTarget::End };
    let pages = closed_page_node(&scratch, runtime.handle(), &authority, (&listen, &nodes), Some(seed));
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is seeded: {:?}", pages.failure(1));
    let seeded = pages.database(1).unwrap();
    assert_eq!(rows(&seeded.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "3", "4", "5", "6"]);

    let writer = client(&authority, 1, &nodes, &["turborel:role:compute", "turborel:range:1"]);
    let epoch = writer.claim(8, ("compute1:7400", "")).unwrap();
    let status = writer.status().unwrap();
    assert_eq!((status.epoch, status.nonce), (epoch, 8), "the writer's claim is in force");
    seed_claim_refused(&authority, &nodes);
    for log in nodes.values() {
        let append = Request::Append { group: 1, epoch, nonce: status.nonce, records: vec![b"forged".to_vec()] };
        assert!(refused(&answer(&authority, log, &PAGES_ONE, &append), "no claim a seed took here"));
    }
    pages.stop();
    for node in &logs {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D3750, D3881. Three log nodes CLOSED,
/// range 1 made and claimed by its writer at `compute1:7400`. A page
/// node's certificate bound to range 1 is refused ORDERED, a claim by an
/// order, while the writer's claim stands, and so is a compute node's.
/// Once the writer claims the range with no address by the nonce an order
/// makes, as it does to restore the range in place, the page node is
/// refused ORDERED by another order and without one, and claims the range
/// by that order, which fences the writer. The claim is kept as a seed's,
/// so the page node appends under it and syncs, and a seed's claim of
/// the range is refused still, by the primary and by each log node given
/// the claim, a backup not yet given it referring the claim to the
/// primary.
#[test]
fn a_closed_page_node_fences_a_writer_only_by_its_order() {
    let scratch = Scratch::new("closed_ordered");
    let authority = pki("closed-ordered");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let making = client(&authority, 1, &nodes, &["turborel:role:pages"]);
    assert!(eventually(|| making.create().unwrap_or(false)), "range 1 is made");
    let writer = client(&authority, 1, &nodes, &["turborel:role:compute", "turborel:range:1"]);
    writer.claim(7, ("compute1:7400", "")).unwrap();
    let order = ordered::fresh().unwrap();
    let pages = client(&authority, 1, &nodes, &PAGES_ONE);
    let unordered = pages.claim_ordered(&order).unwrap_err();
    assert!(unordered.msg.contains("ordered restored by no claim"), "a writer serving: {unordered}");
    let first = nodes.values().next().unwrap();
    let by_compute =
        answer(&authority, first, &["turborel:role:compute", "turborel:range:1"], &Request::Ordered { group: 1, order: order.clone() });
    assert!(refused(&by_compute, "ORDERED"), "a compute node's: {by_compute:?}");

    let epoch = writer.claim(ordered::nonce_of(1, &order), ("", "")).unwrap();
    for other in [ordered::fresh().unwrap(), Vec::new()] {
        let wrong = pages.claim_ordered(&other).unwrap_err();
        assert!(wrong.msg.contains("ordered restored by no claim"), "{wrong}");
    }
    let fence = pages.claim_ordered(&order).unwrap();
    assert!(fence > epoch, "the page node's claim fences the writer's");
    let forged = writer.append((epoch, ordered::nonce_of(1, &order)), &[b"late".to_vec()]).unwrap_err();
    assert!(forged.msg.contains("fenced"), "{forged}");
    let (_, at) = pages.append((fence, ordered::nonce_of(1, &order)), &[b"mark".to_vec()]).unwrap();
    assert_eq!(at, [Lsn(fence.saturating_add(1))], "the page node appends under its claim");
    seed_claim_refused(&authority, &nodes);
    for node in &logs {
        node.stop();
    }
}
