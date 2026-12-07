//! A transaction over three ranges run by a client that speaks the native
//! protocol's frames itself, with no coordinator of its own (RULES.md
//! D3792, D3619): four writers of a spanning database in one process,
//! linked over TCP, and the client served by the writer of range 4, which
//! holds none of the keys it writes.

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::span::{Bounds, Interval};
use turborel::value::Value;
use turborel_protocol::{Reply, Request};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::server::{Raw, start};

use super::super::compute::ComputeNode;
use super::super::compute::linked::Links;
use super::nodes::{LogNodes, compute_config, page_node_of};
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::settings::REPLICATION_TLS;

/// The schema of the ranges client's table, made on each range.
const RANGES: &str = "CREATE SCHEMA RANGES AUTHORIZATION X";
/// The ranges client's table, made on one range and reaching every
/// other as a definition does (RULES.md D3775).
const KV: &str = "CREATE TABLE RANGES.KV (K VARCHAR(1000) PRIMARY KEY, V VARCHAR(32000))";
/// The keys range 2 holds from; range 1 holds those below.
const SECOND: &str = "h";
/// The keys range 3 holds from, up to the end of KV's keys.
const THIRD: &str = "p";

/// KV's name.
fn kv() -> QualifiedName {
    QualifiedName { auth: "RANGES".into(), ident: "KV".into() }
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

/// Bounds of four ranges cut at `second`, `third` and `past`, the last
/// holding every key from `past` on.
fn cut(second: Vec<u8>, third: Vec<u8>, past: Vec<u8>) -> [Bounds; 4] {
    [
        Bounds::serving(1, Interval { low: Vec::new(), high: Some(second.clone()) }, (0, 2)),
        Bounds::serving(2, Interval { low: second, high: Some(third.clone()) }, (1, 3)),
        Bounds::serving(3, Interval { low: third, high: Some(past.clone()) }, (2, 4)),
        Bounds::serving(4, Interval { low: past, high: None }, (3, 0)),
    ]
}

/// KV made on range 4's writer, `dbs[3]`, and reaching ranges 1 to 3 as
/// a definition does, then each range told its bounds: ranges 1 to 3
/// KV's keys, cut at `SECOND` and `THIRD`, and range 4 every key past
/// them. The ranges first hold keys cut by tag alone, as no key of KV is
/// known before it is made.
fn spanned(dbs: &[Database]) {
    for db in dbs {
        db.schema(RANGES).unwrap();
    }
    let by_tag = |n: u64| (n << 40_u32).to_be_bytes().to_vec();
    for (db, told) in dbs.iter().zip(cut(by_tag(1), by_tag(2), by_tag(3))) {
        db.set_span_bounds(told).unwrap();
    }
    let s = dbs[3].session("X");
    s.run(KV).unwrap();
    s.commit().unwrap();
    let tag = dbs[3].span_tag(&kv()).unwrap().unwrap();
    assert!(eventually(|| dbs.iter().all(|db| db.span_tag(&kv()).is_ok_and(|t| t == Some(tag)))), "KV reaches every range");
    let key = |k: &str| dbs[3].span_key(&kv(), &[Value::Char(k.into())]).unwrap();
    let past = tag.checked_add(1).unwrap().to_be_bytes().to_vec();
    for (db, told) in dbs.iter().zip(cut(key(SECOND), key(THIRD), past)) {
        db.set_span_bounds(told).unwrap();
    }
}

/// The replies to `sql` sent as a Query on `raw`, up to its Complete or
/// Error.
fn ran(raw: &mut Raw, sql: &str) -> Vec<Reply> {
    raw.send(&Request::Query { sql: sql.into(), ends: false, attributes: vec![], multi: false });
    let mut replies = Vec::new();
    while let Some(reply) = raw.receive() {
        let last = matches!(reply, Reply::Complete(_) | Reply::Error(_));
        replies.push(reply);
        if last {
            break;
        }
    }
    replies
}

/// Whether `replies` end in a Complete.
fn completed(replies: &[Reply]) -> bool {
    matches!(replies.last(), Some(Reply::Complete(_)))
}

/// Verifies: [EXTENSION] RULES.md D3792, D3619, D3773. Four writers of a
/// spanning database link to each other over TCP. A client that speaks
/// the native protocol's frames itself, asking for no capability, signs in
/// at the writer of range 4, which holds none of KV's keys. It inserts a
/// key of each of ranges 1, 2 and 3 in one transaction and commits it,
/// two requests of SQL and no coordination of its own. Each range then
/// holds its key, committed, read on its own database, none is left
/// prepared, and the client reads all three back.
#[test]
fn a_client_speaking_frames_commits_over_three_ranges_on_a_node_writing_none() {
    let scratch = Scratch::new("spoken");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(8);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, _page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1, 2, 3, 4], None));
    assert!(eventually(|| (1..=4).all(|r| pages.replayed(r).is_some())), "the four ranges are opened");
    let link_of = |range: u64| format!("127.0.0.1:{}", ports[3 + usize::try_from(range).unwrap()]);
    let writers: Vec<(ComputeNode, Database)> =
        (1..=4).map(|range| linked(range, (&log_nodes, &listen, &link_of(range)), &runtime)).collect();
    let dbs: Vec<Database> = writers.iter().map(|(_, db)| db.clone()).collect();
    spanned(&dbs);
    let own = dbs[3].span_bounds().unwrap();
    let key_of = |k: &str| dbs[3].span_key(&kv(), &[Value::Char(k.into())]).unwrap();
    assert!(["a", "m", "x"].iter().all(|k| !own.holds(&key_of(k))), "range 4 holds none of the keys");

    let server = start(&dbs[3], &[]);
    let mut raw = server.raw();
    raw.hello("X");
    assert!(completed(&ran(&mut raw, "INSERT INTO RANGES.KV VALUES ('a', '1'), ('m', '2'), ('x', '3')")));
    assert!(completed(&ran(&mut raw, "COMMIT")));

    // Each range's keys read on its own database, within its own bounds,
    // so the read reaches no other range.
    let bounded = [("a", "K < 'h'"), ("m", "K >= 'h' AND K < 'p'"), ("x", "K >= 'p'")];
    for (db, (key, keys_held)) in dbs.iter().zip(bounded) {
        assert_eq!(rows(&db.session("X"), &format!("SELECT K FROM RANGES.KV WHERE {keys_held}")).unwrap(), [key], "{keys_held}");
        assert!(db.prepared_branches().is_empty(), "{key}: nothing kept prepared");
    }
    let read = ran(&mut raw, "SELECT K, V FROM RANGES.KV ORDER BY K");
    let count: usize = read.iter().map(|r| if let Reply::Rows(rows) = r { rows.len() } else { 0 }).sum();
    assert_eq!(count, 3, "the three keys read back: {read:?}");
    assert!(completed(&read));

    drop(raw);
    server.stop();
    for (node, db) in writers {
        node.stop();
        drop(db.close());
    }
    for (node, _) in &logs {
        node.stop();
    }
    pages.stop();
}
