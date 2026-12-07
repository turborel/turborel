//! Range links between compute nodes in one process (RULES.md D3788):
//! the writer of range 1 opens branches on the writer of range 2 at the
//! link address its claim tells, over TCP, and they write, read, prepare
//! and commit there. A standby of range 2 that takes the range takes its
//! range links too, at the hub it takes parts at.

use std::time::Duration;

use turborel::ast::IsolationLevel;
use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::span::wire::{Change, Define, Message, Open};
use turborel::span::{BranchLink, Ranger};
use turborel::value::types::TypeRegistry;
use turborel::value::{Decimal, Value};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::client::LogClient;
use super::super::compute::ComputeNode;
use super::super::compute::linked::Links;
use super::super::follower::{FollowConfig, FollowerNode};
use super::nodes::{LogNodes, TICK, compute_config, page_node};
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::replication::Spanning;
use crate::settings::REPLICATION_TLS;

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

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

/// Sends `message` on `link` and gives its answer, within 30 seconds.
fn asked(link: &dyn BranchLink, message: &Message) -> Message {
    link.send(message.encode()).unwrap();
    answer(link)
}

/// The next answer on `link`, within 30 seconds.
fn answer(link: &dyn BranchLink) -> Message {
    for _ in 0..300_u32 {
        if let Some(bytes) = link.recv(Duration::from_millis(100)).unwrap() {
            return Message::decode(&bytes, &TypeRegistry::default()).unwrap();
        }
    }
    panic!("no answer within 30 seconds");
}

/// Verifies: [EXTENSION] RULES.md D3788, D3776. Two writers of ranges
/// taking range links claim with their link addresses, which the log
/// nodes tell. The writer of range 1 opens a branch on range 2 over TCP:
/// it inserts and gets rows there and commits, and the rows are range 2's.
/// A second branch prepares, answered with range 2's clock reading, which
/// moves range 1's clock past it, and commits at its decision. A third
/// runs a definition there (RULES.md D3786), its table taking the tag
/// given.
#[test]
fn a_writer_opens_branches_on_another_over_range_links() {
    let scratch = Scratch::new("range_links");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(6);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, _page_db) = page_node(&scratch, runtime.handle(), &listen, &log_nodes);
    assert!(eventually(|| pages.replayed(1).is_some() && pages.replayed(2).is_some()), "both ranges are opened");
    let link_of = |n: usize| format!("127.0.0.1:{}", ports[n]);
    let (one, one_db) = linked(1, (&log_nodes, &listen, &link_of(4)), &runtime);
    let (two, two_db) = linked(2, (&log_nodes, &listen, &link_of(5)), &runtime);
    assert_eq!(one_db.ranger().map(|r| r.own()), Some(1), "the writer's database is given its ranges");
    two_db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let client = LogClient::new(2, &log_nodes, None, (TICK.saturating_mul(100), TICK));
    assert_eq!(client.status().unwrap().link, link_of(5), "the claim tells where range 2 takes range links");

    let ranges = Spanning::new(&one_db, 1, (&log_nodes, None), (TICK.saturating_mul(100), TICK), runtime.handle()).unwrap();
    committed(&ranges, &two_db);
    decided(&ranges, &two_db);
    defined(&ranges, &two_db);

    one.stop();
    two.stop();
    drop(one_db.close());
    drop(two_db.close());
    for (node, _) in &logs {
        node.stop();
    }
    pages.stop();
}

/// The table both branches write, range 2's `APP.T`.
fn table() -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: "T".into() }
}

/// Opens the branch `name` on range 2 through `ranges`, as APP at
/// SERIALIZABLE.
fn opened(ranges: &Spanning, name: &[u8]) -> Box<dyn BranchLink> {
    let branch = ranges.open(2).unwrap();
    let open = Open { name: name.to_vec(), auth: "APP".into(), role: None, level: IsolationLevel::Serializable, seen: ranges.now() };
    assert!(matches!(asked(&*branch, &Message::Open(open)), Message::Opened));
    branch
}

/// A branch on range 2 inserts two rows, gets one and commits, and the
/// rows are `two`'s.
fn committed(ranges: &Spanning, two: &Database) {
    let branch = opened(ranges, b"first");
    let insert = Message::Write(table(), vec![Change::Insert(vec![int(1), int(10)]), Change::Insert(vec![int(2), int(20)])]);
    assert!(matches!(asked(&*branch, &insert), Message::Done(2)));
    branch.send(Message::Get(table(), vec![vec![int(2)]]).encode()).unwrap();
    let Message::Rows(got) = answer(&*branch) else { panic!("no rows") };
    assert_eq!(got.len(), 1);
    assert!(matches!(answer(&*branch), Message::Done(1)));
    assert!(matches!(asked(&*branch, &Message::Commit(0)), Message::Done(0)));
    assert_eq!(rows(&two.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap(), ["1,10", "2,20"]);
}

/// A branch on range 2 updates a row and prepares, its prepare time
/// moving `ranges`' clock past it, and commits at its decision.
fn decided(ranges: &Spanning, two: &Database) {
    let second = opened(ranges, b"second");
    let update = Message::Write(table(), vec![Change::Update(vec![int(1)], vec![int(1), int(11)])]);
    let updated = asked(&*second, &update);
    assert!(matches!(updated, Message::Done(1)), "{updated:?}");
    let Message::Prepared(time) = asked(&*second, &Message::Prepare(ranges.now(), vec![])) else { panic!("not prepared") };
    ranges.saw(time);
    assert!(ranges.now() > time, "range 1's clock moved past range 2's prepare time");
    assert_eq!(two.prepared_branches().len(), 1);
    assert!(matches!(asked(&*second, &Message::Commit(time.saturating_add(16))), Message::Done(0)));
    assert!(eventually(|| two.prepared_branches().is_empty()));
    assert_eq!(rows(&two.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap(), ["1,11", "2,20"]);
}

/// Verifies: [EXTENSION] RULES.md D3788, D3743. A standby of range 2
/// taking parts at its hub takes range 2 once its writer stops, and with
/// it range 2's links: its claim tells its hub's address, and a branch
/// range 1 opens there writes and commits on the standby's database.
#[test]
fn a_standby_that_takes_its_range_takes_its_range_links() {
    let scratch = Scratch::new("range_links_standby");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(7);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, _page_db) = page_node(&scratch, runtime.handle(), &listen, &log_nodes);
    assert!(eventually(|| pages.replayed(1).is_some() && pages.replayed(2).is_some()), "both ranges are opened");
    let link_of = |n: usize| format!("127.0.0.1:{}", ports[n]);
    let (one, one_db) = linked(1, (&log_nodes, &listen, &link_of(4)), &runtime);
    let (two, two_db) = linked(2, (&log_nodes, &listen, &link_of(5)), &runtime);
    two_db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let standby_db = configured(&[(REPLICATION_TLS, "OFF")]);
    let hub = listening_at(&link_of(6));
    let follow = FollowConfig { listen: Some(hub.clone()), standby: true };
    let standby = FollowerNode::start(&standby_db, &compute_config(2, &log_nodes, &listen), (&follow, Some(runtime.handle()))).unwrap();
    let follows = || rows(&standby_db.session("APP"), "SELECT COUNT(*) FROM T");
    assert!(eventually(|| follows().is_ok()), "the standby follows range 2: {:?}", follows().err());
    two.stop();
    assert!(eventually(|| standby.epoch().is_some()), "the standby takes range 2");
    let client = LogClient::new(2, &log_nodes, None, (TICK.saturating_mul(100), TICK));
    assert_eq!(client.status().unwrap().link, hub, "the claim tells the standby's hub");
    assert_eq!(standby_db.ranger().map(|r| r.own()), Some(2), "the standby's database is given its ranges");

    let ranges = Spanning::new(&one_db, 1, (&log_nodes, None), (TICK.saturating_mul(100), TICK), runtime.handle()).unwrap();
    committed(&ranges, &standby_db);

    one.stop();
    standby.stop();
    drop(one_db.close());
    drop(two_db.close());
    drop(standby_db.close());
    for (node, _) in &logs {
        node.stop();
    }
    pages.stop();
}

/// A branch on range 2 makes a table with the span tag given and commits,
/// and range 2 holds it under that tag.
fn defined(ranges: &Spanning, two: &Database) {
    let branch = opened(ranges, b"third");
    let u = QualifiedName { auth: "APP".into(), ident: "U".into() };
    let sql = "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY)".to_owned();
    let define = Define { sql, schema: "APP".into(), tags: vec![(u.clone(), (1_u64 << 40_u32) + 77_u64)], alone: false };
    let answer = asked(&*branch, &Message::Define(define));
    assert!(matches!(answer, Message::Defined(..)), "{answer:?}");
    assert_eq!(two.span_tag(&u).unwrap(), None, "made once the branch commits");
    assert!(matches!(asked(&*branch, &Message::Commit(0)), Message::Done(0)));
    assert_eq!(two.span_tag(&u).unwrap(), Some((1_u64 << 40_u32) + 77_u64));
}
