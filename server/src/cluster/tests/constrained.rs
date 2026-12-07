//! Constraints and sequence generators over two ranges whose writers link
//! to each other over TCP (RULES.md D3784, D3785, D3787, D3788). The
//! tables are made on range 1 and reach range 2 as definitions do
//! (RULES.md D3786). Range 1 holds the rows of P keyed below 1000, and
//! range 2 the rest of P, the entries of P's UNIQUE column U, and the
//! rows of C.

use std::collections::BTreeSet;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::error::Code;
use turborel::span::{Bounds, Interval};
use turborel::value::{Decimal, Value};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::compute::ComputeNode;
use super::super::compute::linked::Links;
use super::nodes::{LogNodes, compute_config, page_node};
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::settings::REPLICATION_TLS;

/// The definitions run on range 1.
const DEFINITIONS: [&str; 3] = [
    "CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY, U INTEGER UNIQUE)",
    "CREATE TABLE C (K INTEGER NOT NULL PRIMARY KEY, P INTEGER REFERENCES P ON DELETE CASCADE, \
                     Q INTEGER REFERENCES P DEFERRABLE INITIALLY DEFERRED)",
    "CREATE SEQUENCE S",
];

/// The writer of `range` taking range links at `link`, and its database,
/// with schema APP.
fn linked(range: u64, (log_nodes, page, link): (&LogNodes, &str, &str), runtime: &tokio::runtime::Runtime) -> (ComputeNode, Database) {
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    let mut config = compute_config(range, log_nodes, page);
    config.link = listening_at(link);
    let links = Links::listen(&db, &config, runtime.handle()).unwrap();
    let node = ComputeNode::start(&db, &config).unwrap();
    node.linked(links);
    db.schema("CREATE SCHEMA AUTHORIZATION APP").unwrap();
    (node, db)
}

/// Range 1's bounds up to `split`, and range 2's from it.
fn split(one: &Database, two: &Database, split: &[u8]) {
    one.set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(split.to_vec()) }, (0, 2))).unwrap();
    two.set_span_bounds(Bounds::serving(2, Interval { low: split.to_vec(), high: None }, (1, 0))).unwrap();
}

/// The result of `sql` in `db`'s session, its code if it fails.
fn ran(db: &Database, sql: &str) -> Result<(), Code> {
    let s = db.session("APP");
    s.run(sql).map(drop).map_err(|e| e.code)?;
    s.commit().map_err(|e| e.code)
}

/// Verifies: [EXTENSION] RULES.md D3784, D3785, D3787, D3788. Over TCP,
/// a UNIQUE value held on range 1 is refused to a row of range 2 with
/// SQLCODE -201, a child of range 2 referencing no parent is refused, a
/// parent's delete on range 2 cascades to its child, a deferred reference
/// to no parent fails its commit with SQLCODE -913, and NEXT VALUE FOR
/// drawn on both writers gives no value twice.
#[test]
fn constraints_and_sequences_hold_between_writers_over_tcp() {
    let scratch = Scratch::new("range_constraints");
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
    split(&one_db, &two_db, &[1]);
    for sql in DEFINITIONS {
        ran(&one_db, sql).unwrap();
    }
    let p = QualifiedName { auth: "APP".into(), ident: "P".into() };
    assert_eq!(two_db.span_tags().unwrap(), one_db.span_tags().unwrap(), "the definitions reached range 2");
    split(&one_db, &two_db, &one_db.span_key(&p, &[Value::Exact(Decimal::new(1000, 0))]).unwrap());

    ran(&one_db, "INSERT INTO P VALUES (1, 5), (2000, 6)").unwrap();
    assert_eq!(ran(&one_db, "INSERT INTO P VALUES (1500, 5)"), Err(Code::Constraint));
    assert_eq!(ran(&one_db, "INSERT INTO C VALUES (1, 7, NULL)"), Err(Code::Constraint));
    ran(&one_db, "INSERT INTO C VALUES (1, 2000, NULL), (2, 1, NULL)").unwrap();
    ran(&one_db, "DELETE FROM P WHERE K = 2000").unwrap();
    assert_eq!(rows(&one_db.session("APP"), "SELECT K, P FROM C ORDER BY K").unwrap(), ["2,1"]);
    assert_eq!(ran(&one_db, "INSERT INTO C VALUES (3, NULL, 9)"), Err(Code::CommitFailed));

    let mut drawn = Vec::new();
    for round in 0..20_u32 {
        let db = if round.is_multiple_of(2) { &one_db } else { &two_db };
        drawn.extend(rows(&db.session("APP"), "SELECT NEXT VALUE FOR S FROM P WHERE K = 1").unwrap());
    }
    let distinct: BTreeSet<&String> = drawn.iter().collect();
    assert_eq!((drawn.len(), distinct.len()), (20, 20), "{drawn:?}");

    one.stop();
    two.stop();
    drop(one_db.close());
    drop(two_db.close());
    for (node, _) in &logs {
        node.stop();
    }
    pages.stop();
}
