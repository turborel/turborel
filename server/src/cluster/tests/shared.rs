//! Copies of ranges made by two page nodes sharing one store, CLOSED: each
//! copy owned by the node making it, so no node undoes another's (RULES.md
//! D4082), and a copy refused as a range a drop recorded and not done
//! drops (RULES.md D4080, D3981).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use turborel::backup::{BackupTarget, DirectoryTarget};
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::space_name;
use turborel::value::Value;
use turborel_replication::ReplicaId;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::tls::{Pki, pki};

use super::super::pages::copy_cut::{self, Step};
use super::super::pages::{PageNode, PagesConfig, drop_cut, owning_path};
use super::super::stores::RangeStores;
use super::closed::closed_logs;
use super::derived::{PAGES, as_owner, writer};
use super::nodes::TICK;
use super::roled::presenting;
use super::{eventually, listening_at, node_ports};
use crate::settings::cluster::{CLOSED, DROP_RANGES, RANGES};

/// A page node `name` keeping `range` at `listen` over `nodes`, CLOSED,
/// its records in `scratch` under `name`, its CLUSTER.DROP_RANGES
/// `dropped`, and its database. Every page node of the scratch directory
/// keeps its ranges in the one store there.
fn page_node(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    authority: &Pki,
    (listen, nodes): (&str, &BTreeMap<ReplicaId, String>),
    (name, range, dropped): (&str, u64, &str),
) -> (PageNode, Database) {
    let page_db = presenting(authority, name, &PAGES, CLOSED);
    for (setting, value) in [(RANGES, range.to_string()), (DROP_RANGES, dropped.to_owned())] {
        page_db.set_setting(setting, &Value::Char(value.as_str().into())).unwrap();
    }
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    page_db.open_files(&fs, std::path::Path::new("/pages"), &OpenOptions::default()).unwrap();
    let store = Arc::new(RangeStores::new(Arc::new(DirectoryTarget::new("store", &scratch.path("store")).unwrap()), "store"));
    let config = PagesConfig {
        listen: listen.to_owned(),
        ranges: vec![range],
        log_nodes: nodes.clone(),
        tick: TICK,
        log_wait: Duration::from_secs(10),
        keep_seconds: 3600,
        cache_bytes: 16 << 20,
        request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        seed: None,
        records: Some(scratch.path(name)),
    };
    let pages = PageNode::start(&page_db, runtime, store, config).unwrap();
    assert!(eventually(|| pages.replayed(range).is_some()), "range {range} is opened: {:?}", pages.failure(range));
    (pages, page_db)
}

/// Whether the shared store of `scratch` names an owner of a copy as
/// range `range`.
fn owned(scratch: &Scratch, range: u64) -> bool {
    DirectoryTarget::new("store", &scratch.path("store")).unwrap().size(&space_name(&owning_path(range))).is_ok()
}

/// Verifies: [EXTENSION] RULES.md D4082, D3731, D3981, D4080. Two page
/// nodes CLOSED share one store, A keeping range 1 and B range 2, each
/// with its records. A drop of range 76 on A, recorded DROPPING, crashes
/// before its group is dropped, and with CLUSTER.DROP_RANGES no longer
/// naming it, a copy as range 76 is refused while its drop is not done. A
/// copy of range 1 as range 77 on A is cut short once made in the store,
/// as a crash leaves it, still A's. B's copy of range 2 as range 77 is
/// refused, leaving A's copy, which A, asked again, undoes and makes
/// whole, holding range 1's rows, and lets its ownership go. A copy as
/// range 78 cut short on A, as by a node gone for good, is cleared by a
/// drop of range 78 on B, after which B makes it.
///
/// Regression test (R-TEST-7). A copy undid whatever it found marked, so
/// B removed A's copy as it was made and made range 77 of its own range.
#[test]
fn page_nodes_sharing_a_store_undo_only_their_own_copies() {
    let scratch = Scratch::new("shared_copies");
    let authority = pki("shared-copies");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let ports = node_ports(2);
    let (at_a, at_b) = (listening_at(&format!("localhost:{}", ports[0])), listening_at(&format!("localhost:{}", ports[1])));
    drop_cut::crash(76);
    let (a, a_db) = page_node(&scratch, runtime.handle(), &authority, (&at_a, &nodes), ("a", 1, "76"));
    let (b, _b_db) = page_node(&scratch, runtime.handle(), &authority, (&at_b, &nodes), ("b", 2, ""));
    let one = writer(&authority, 1, (&at_a, &nodes));
    let two = writer(&authority, 2, (&at_b, &nodes));
    for (db, values) in [(&one.1, "(1), (2)"), (&two.1, "(20)")] {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
        let s = db.session("APP");
        s.run(&format!("INSERT INTO T VALUES {values}")).unwrap();
        s.commit().unwrap();
    }

    refused_while_dropped(&a_db, &one.1);

    copy_cut::at(77, Step::Branched);
    let cut = as_owner(&one.1, "CREATE DATABASE COPY 'range77'").unwrap_err();
    assert!(cut.msg.contains("cut short"), "{cut}");
    assert!(owned(&scratch, 77), "A owns the copy it left");
    let other = as_owner(&two.1, "CREATE DATABASE COPY 'range77'").unwrap_err();
    assert!(other.msg.contains("being copied by another page node"), "{other}");
    as_owner(&one.1, "CREATE DATABASE COPY 'range77'").unwrap();
    assert!(eventually(|| a.replayed(77).is_some()), "range 77 is kept by A: {:?}", a.failure(77));
    assert!(!owned(&scratch, 77), "the ownership goes once the copy is made");
    let copy = writer(&authority, 77, (&at_a, &nodes));
    assert_eq!(rows(&copy.1.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"], "range 1's rows");

    cleared_by_a_drop(&scratch, &b, (&one.1, &two.1));

    for (node, db) in [copy, two, one] {
        node.stop();
        drop(db.close());
    }
    for node in [a, b] {
        node.stop();
    }
    for node in &logs {
        node.stop();
    }
}

/// A copy as range 76, whose drop on the page node of `a_db` crashed
/// recorded DROPPING, refused of `one`'s range once CLUSTER.DROP_RANGES
/// no longer names it.
fn refused_while_dropped(a_db: &Database, one: &Database) {
    assert!(eventually(|| !drop_cut::crashing(76)), "the drop of range 76 crashed");
    a_db.set_setting(DROP_RANGES, &Value::Char("".into())).unwrap();
    let dropping = as_owner(one, "CREATE DATABASE COPY 'range76'").unwrap_err();
    assert!(dropping.msg.contains("range 76 is being dropped"), "{dropping}");
}

/// A copy of `one`'s range as range 78 cut short, owned by its node, then
/// range 78 dropped on `b`, which clears the ownership, and made of
/// `two`'s range on `b`.
fn cleared_by_a_drop(scratch: &Scratch, b: &PageNode, (one, two): (&Database, &Database)) {
    copy_cut::at(78, Step::Branched);
    let left = as_owner(one, "CREATE DATABASE COPY 'range78'").unwrap_err();
    assert!(left.msg.contains("cut short") && owned(scratch, 78), "{left}");
    assert!(b.drop_range(78).unwrap(), "range 78 is dropped on B");
    assert!(!owned(scratch, 78), "the drop clears A's ownership");
    as_owner(two, "CREATE DATABASE COPY 'range78'").unwrap();
    assert!(eventually(|| b.replayed(78).is_some()), "range 78 is kept by B: {:?}", b.failure(78));
}
