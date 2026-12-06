//! Log and page nodes over mutual TLS with CLUSTER.CERTIFICATES CLOSED,
//! each request taken of the roles that ask it and of no other (RULES.md
//! D3760, D3761): a compute node's certificate claims and is refused a
//! floor, a group's making and a member's link, a page node's makes and
//! follows a range and claims none, a follower's reads, and certificates
//! naming no role, or a compute node's naming no range, are refused
//! everything. A node closed takes no plain link and checks its own
//! certificate as it starts.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use turborel::backup::DirectoryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::diagnostics::{Diagnostics, Event, ReplicaChange};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, SqlState};
use turborel_replication::service::{Answer, Refusal, Request};
use turborel_replication::{Lsn, ReplicaId};
use turborel_test_support::Scratch;
use turborel_test_support::tls::{Pki, node_certificate, pki};

use super::super::client::LogClient;
use super::super::logs::{LogConfig, LogNode};
use super::super::pages::{PageNode, PagesConfig};
use super::super::roles::{CertifiedRole, own_fits};
use super::super::stores::RangeStores;
use super::certified::log_node;
use super::{configured, eventually, listening_at, node_ports};
use crate::replication::{Asking, client_tls};
use crate::settings::cluster::{CERTIFICATES, CLOSED, OPEN, ROLE, STANDBY};
use crate::settings::{REPLICATION_CA, REPLICATION_TLS, REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY};

/// The tick of the nodes.
const TICK: Duration = Duration::from_millis(20);

/// A database whose links present a certificate `authority` issued as
/// `name`, naming `uris`, the others verified by `authority`, and
/// CLUSTER.CERTIFICATES `policy`.
pub(super) fn presenting(authority: &Pki, name: &str, uris: &[&str], policy: &str) -> Database {
    let uris: Vec<String> = uris.iter().map(|u| (*u).to_owned()).collect();
    let identity = node_certificate(authority, name, &uris);
    let at = |path: &std::path::Path| path.display().to_string();
    let (ca, chain, key) = (at(&authority.authority), at(&identity.chain), at(&identity.key));
    configured(&[
        (REPLICATION_CA, ca.as_str()),
        (REPLICATION_TLS_CERTIFICATE, chain.as_str()),
        (REPLICATION_TLS_KEY, key.as_str()),
        (CERTIFICATES, policy),
    ])
}

/// Keeps the reasons of the links refused.
struct Refusals(Arc<Mutex<Vec<String>>>);

impl Diagnostics for Refusals {
    fn event(&self, event: &Event) {
        if let Event::Replica { change: ReplicaChange::ConnectionRefused { why, .. } } = event {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(why.clone());
        }
    }
}

/// The answer of the node at `address` to `request`, asked over a link
/// presenting `authority`'s certificate naming `uris`.
pub(super) fn answer(authority: &Pki, address: &str, uris: &[&str], request: &Request) -> Answer {
    let tls = client_tls(&presenting(authority, "asker", uris, CLOSED)).unwrap();
    Asking::new(address.to_owned(), tls, Duration::from_secs(10)).ask(request).unwrap()
}

/// Whether `answer` is a refusal saying `why`.
fn refused(answer: &Answer, why: &str) -> bool {
    matches!(answer, Answer::Refused(Refusal::Unbound(said)) if said.contains(why))
}

/// Whether `answer` is no refusal by role or range.
fn taken(answer: &Answer) -> bool {
    !matches!(answer, Answer::Refused(Refusal::Unbound(_)))
}

/// A compute node's certificate of range 1.
const COMPUTE_ONE: [&str; 2] = ["turborel:role:compute", "turborel:range:1"];
/// A follower's certificate of range 1.
const FOLLOWER_ONE: [&str; 2] = ["turborel:role:follower", "turborel:range:1"];

/// Verifies: [EXTENSION] RULES.md D3760, D3761. Three log nodes and a page
/// node over mutual TLS, CLOSED. Log nodes 1 and 2 hold certificates of
/// role log, and node 3 a compute node's of range 1, so node 1 refuses its
/// member's link of the group, told once. The page node, of role pages,
/// makes range 1 and follows it. A compute node's certificate of range 1
/// claims it and is refused FLOOR and CREATE. A follower's reads the log
/// and is refused a claim. A page node's is refused a claim and reads the
/// log. A compute node's naming no range, and one naming no role, are
/// refused STATUS. At the page node a compute node's lists and pins, a
/// follower's asks a size, a log node's is refused LIST and a page node's
/// PIN.
#[test]
fn a_closed_cluster_takes_each_request_of_the_roles_that_ask_it() {
    let scratch = Scratch::new("roled_links");
    let authority = pki("roled-links");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let nodes: BTreeMap<ReplicaId, String> =
        ports[..3].iter().zip(1_u32..).map(|(port, n)| (ReplicaId(n), format!("localhost:{port}"))).collect();
    let told = Arc::new(Mutex::new(Vec::new()));
    let logs: Vec<(LogNode, Database)> =
        (1..=3_u32).map(|me| closed_log_node(&scratch, &runtime, &authority, (me, &nodes), &told)).collect();
    let listen = listening_at(&format!("localhost:{}", ports[3]));
    let pages = closed_page_node(&scratch, runtime.handle(), &authority, (&listen, &nodes));
    assert!(eventually(|| pages.replayed(1).is_some()), "the page node makes and opens range 1: {:?}", pages.failure(1));
    log_requests(&authority, &nodes);
    page_requests(&authority, &listen);
    let member = "a member's link of group 1: a member's link is asked by a node of role log alone";
    let refusals = || told.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|why| why.contains(member)).count();
    assert!(eventually(|| refusals() > 0), "log node 1 refuses node 3's link: {:?}", told.lock().unwrap_or_else(PoisonError::into_inner));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(refusals(), 1, "told once");
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}

/// Log node `me` of `nodes`, CLOSED, its certificate of role log, but
/// node 3's a compute node's of range 1; node 1 keeps in `told` the
/// reasons of the links it refuses.
fn closed_log_node(
    scratch: &Scratch,
    runtime: &tokio::runtime::Runtime,
    authority: &Pki,
    (me, nodes): (u32, &BTreeMap<ReplicaId, String>),
    told: &Arc<Mutex<Vec<String>>>,
) -> (LogNode, Database) {
    let uris: &[&str] = if me == 3 { &COMPUTE_ONE } else { &["turborel:role:log"] };
    let db = presenting(authority, &format!("log{me}"), uris, CLOSED);
    if me == 1 {
        db.set_diagnostics(Box::new(Refusals(Arc::clone(told)))).unwrap();
    }
    log_node(scratch, runtime, (me, nodes), db)
}

/// A page node keeping range 1 at `listen` over the log nodes `nodes`,
/// CLOSED, its certificate of role pages.
fn closed_page_node(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    authority: &Pki,
    (listen, nodes): (&str, &BTreeMap<ReplicaId, String>),
) -> PageNode {
    let page_db = presenting(authority, "pages", &["turborel:role:pages"], CLOSED);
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
        seed: None,
        records: None,
    };
    PageNode::start(&page_db, runtime, store, config).unwrap()
}

/// The requests of each role asked of the log nodes `nodes`.
fn log_requests(authority: &Pki, nodes: &BTreeMap<ReplicaId, String>) {
    let compute = client_tls(&presenting(authority, "compute", &COMPUTE_ONE, CLOSED)).unwrap();
    let writer = LogClient::new(1, nodes, compute.as_ref(), (Duration::from_secs(10), TICK));
    assert!(writer.claim(7, ("c1:7400", "")).unwrap() > 0, "a compute node claims its range");
    let log = &nodes[&ReplicaId(1)];
    let ask = |uris: &[&str], request: &Request| answer(authority, log, uris, request);
    assert!(refused(&ask(&COMPUTE_ONE, &Request::Floor { group: 1, through: Lsn(1) }), "FLOOR is asked by a node of role pages alone"));
    assert!(refused(&ask(&COMPUTE_ONE, &Request::Create { group: 1 }), "CREATE is asked by a node of role pages alone"));
    let claim = Request::Claim { group: 1, nonce: 9, address: "c9:7400".into(), link: String::new() };
    let read = Request::Read { group: 1, from: Lsn(1), most: 1024 };
    assert!(taken(&ask(&FOLLOWER_ONE, &read)), "a follower reads the log");
    assert!(refused(&ask(&FOLLOWER_ONE, &claim), "CLAIM is asked by a node of role compute alone"));
    assert!(refused(&ask(&["turborel:role:pages"], &claim), "CLAIM is asked by a node of role compute alone"));
    assert!(taken(&ask(&["turborel:role:pages"], &read)), "a page node reads the log");
    assert!(refused(&ask(&["turborel:role:compute"], &Request::Status { group: 1 }), "binds no range"));
    assert!(refused(&ask(&["turborel:range:1"], &Request::Status { group: 1 }), "names no role"));
}

/// The requests of each role asked of the page node at `listen`.
fn page_requests(authority: &Pki, listen: &str) {
    let at_pages = |uris: &[&str], request: &Request| answer(authority, listen, uris, request);
    let list = Request::List { group: 1, prefix: String::new() };
    assert!(matches!(at_pages(&COMPUTE_ONE, &list), Answer::Names(names) if !names.is_empty()), "a compute node lists its range");
    assert!(taken(&at_pages(&COMPUTE_ONE, &Request::Pin { group: 1, holder: 7 })), "a compute node pins");
    assert!(taken(&at_pages(&FOLLOWER_ONE, &Request::Size { group: 1, name: "x".into() })), "a follower asks a size");
    assert!(refused(&at_pages(&["turborel:role:log"], &list), "LIST is asked by a node of role compute or follower alone"));
    let pin = at_pages(&["turborel:role:pages"], &Request::Pin { group: 1, holder: 7 });
    assert!(refused(&pin, "PIN is asked by a node of role compute or follower alone"));
}

/// Verifies: [EXTENSION] RULES.md D3760, D3761. A log node CLOSED with
/// REPLICATION.TLS OFF does not start, SQLCODE -910, and a compute node so
/// set is refused by the cluster's start before it links. OPEN, a node
/// with plain links passes. CLOSED, a compute node's own certificate of
/// role compute and range 1 fits it, one naming no range or another role
/// or no role is refused with SQLSTATE 28T02, and a page node's not
/// binding each of its ranges is refused naming the range. OPEN takes one
/// naming no role, and a log node's naming no range fits it CLOSED.
#[test]
fn a_closed_node_takes_no_plain_link_and_checks_its_own_certificate() {
    let scratch = Scratch::new("roled_own");
    let runtime = crate::runtime::runtime(Some(1)).unwrap();
    let plain = configured(&[(REPLICATION_TLS, "OFF"), (CERTIFICATES, CLOSED)]);
    let nodes: BTreeMap<ReplicaId, String> = BTreeMap::from([(ReplicaId(1), format!("127.0.0.1:{}", node_ports(1)[0]))]);
    let config = LogConfig {
        members: (ReplicaId(1), nodes.clone()),
        listen: listening_at(&nodes[&ReplicaId(1)]),
        dir: scratch.path("log1"),
        tick: TICK,
        retain_bytes: 1 << 20,
        hold: Duration::from_secs(1),
    };
    let refused = LogNode::start(&plain, runtime.handle(), config).err().unwrap();
    assert_eq!(refused.code, Code::Api);
    assert!(refused.msg.contains("CLUSTER.CERTIFICATES is CLOSED"), "{refused}");
    let computing = configured(&[(REPLICATION_TLS, "OFF"), (CERTIFICATES, CLOSED), (ROLE, "COMPUTE")]);
    let started = crate::cluster::start(&computing, std::path::Path::new(""), runtime.handle()).err().unwrap();
    assert_eq!(started.code, Code::Api, "{started}");
    own_fits(&configured(&[(REPLICATION_TLS, "OFF"), (CERTIFICATES, OPEN)]), CertifiedRole::Compute, &[1]).unwrap();

    let authority = pki("roled-own");
    let fits = |uris: &[&str], policy: &str, role: CertifiedRole, ranges: &[u64]| {
        own_fits(&presenting(&authority, "own", uris, policy), role, ranges)
    };
    fits(&COMPUTE_ONE, CLOSED, CertifiedRole::Compute, &[1]).unwrap();
    for (uris, why) in [
        (&["turborel:role:compute"][..], "binds no range"),
        (&["turborel:role:pages", "turborel:range:1"][..], "other roles than compute"),
        (&["turborel:range:1"][..], "names no role"),
    ] {
        let wrong = fits(uris, CLOSED, CertifiedRole::Compute, &[1]).unwrap_err();
        assert_eq!((wrong.code, wrong.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND), "{wrong}");
        assert!(wrong.msg.contains(why), "{wrong}");
    }
    let unbound = fits(&["turborel:role:pages", "turborel:range:1"], CLOSED, CertifiedRole::Pages, &[1, 2]).unwrap_err();
    assert!(unbound.msg.contains("range 2"), "{unbound}");
    fits(&["turborel:range:1"], OPEN, CertifiedRole::Compute, &[1]).unwrap();
    fits(&["turborel:role:log"], CLOSED, CertifiedRole::Log, &[]).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3606, D3760, D3761. The cluster's start
/// checks a follower's own certificate as its role's: CLOSED with plain
/// links it does not start, SQLCODE -910, and over TLS a certificate of
/// role compute for range 1 does not serve it, SQLSTATE 28T02, naming its
/// role follower. One of role follower for range 1 fits a follower, and
/// one of role follower naming no range does not, CLOSED.
#[test]
fn a_follower_starts_only_on_a_certificate_of_its_role() {
    let runtime = crate::runtime::runtime(Some(1)).unwrap();
    let start = |db: &Database| {
        db.set_setting(ROLE, &turborel::value::Value::Char("FOLLOWER".into())).unwrap();
        crate::cluster::start(db, std::path::Path::new(""), runtime.handle()).err().unwrap()
    };
    let plain = start(&configured(&[(REPLICATION_TLS, "OFF"), (CERTIFICATES, CLOSED)]));
    assert_eq!(plain.code, Code::Api, "{plain}");
    assert!(plain.msg.contains("CLUSTER.CERTIFICATES is CLOSED"), "{plain}");
    let authority = pki("roled-follower");
    let computing = start(&presenting(&authority, "computing", &COMPUTE_ONE, CLOSED));
    assert_eq!((computing.code, computing.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND), "{computing}");
    assert!(computing.msg.contains("other roles than follower"), "{computing}");
    let follower = |uris: &[&str]| own_fits(&presenting(&authority, "following", uris, CLOSED), CertifiedRole::Follower, &[1]);
    follower(&["turborel:role:follower", "turborel:range:1"]).unwrap();
    let unbound = follower(&["turborel:role:follower"]).unwrap_err();
    assert!(unbound.msg.contains("of role follower, binds no range"), "{unbound}");
}

/// Verifies: [EXTENSION] RULES.md D3743, D3761. A follower with
/// CLUSTER.STANDBY ON writes its range once it takes it, so the cluster's
/// start checks its own certificate as a compute node's too: CLOSED, one
/// of role follower alone does not serve it, SQLSTATE 28T02, naming the
/// role compute, and one naming both roles and range 1 passes the checks,
/// the start then refused for the settings alone, SQLCODE -910.
#[test]
fn a_standby_starts_only_on_a_certificate_of_both_roles() {
    let runtime = crate::runtime::runtime(Some(1)).unwrap();
    let authority = pki("roled-standby");
    let start = |uris: &[&str]| {
        let db = presenting(&authority, "standing", uris, CLOSED);
        db.set_setting(ROLE, &turborel::value::Value::Char("FOLLOWER".into())).unwrap();
        db.set_setting(STANDBY, &turborel::value::Value::Char("ON".into())).unwrap();
        crate::cluster::start(&db, std::path::Path::new(""), runtime.handle()).err().unwrap()
    };
    let following = start(&["turborel:role:follower", "turborel:range:1"]);
    assert_eq!((following.code, following.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND), "{following}");
    assert!(following.msg.contains("other roles than compute"), "{following}");
    let both = start(&["turborel:role:follower", "turborel:role:compute", "turborel:range:1"]);
    assert_eq!(both.code, Code::Api, "{both}");
    assert!(both.msg.contains("CLUSTER.LOG_NODES"), "{both}");
}
