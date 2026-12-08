//! What each kind of node shows of the cluster, and to whom (RULES.md
//! D3551 to D3553), and a copy of a range refused on its compute node
//! (RULES.md D3550), on three log nodes, a page node keeping ranges 1 and 2,
//! and a compute node writing range 1, in one process.

use turborel::db::Database;
use turborel::error::{Code, SqlState};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::compute::ComputeNode;
use super::super::logs::LogNode;
use super::super::pages::PageNode;
use super::nodes::{LogNodes, compute, log_service, page_node};
use super::{addresses, eventually, listening_at, node_ports};

/// A cluster started, its log nodes, its page node at its address, and the
/// compute node of range 1, each with its database.
struct Started {
    log_nodes: LogNodes,
    logs: Vec<(LogNode, Database)>,
    pages: (PageNode, Database, String),
    one: (ComputeNode, Database),
}

impl Started {
    /// The cluster, its nodes' databases kept under `scratch`, on `runtime`.
    fn new(scratch: &Scratch, runtime: &tokio::runtime::Runtime) -> Started {
        let ports = node_ports(4);
        let log_nodes = addresses(&ports[..3]);
        let logs = log_service(scratch, runtime, &log_nodes);
        let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
        let (pages, page_db) = page_node(scratch, runtime.handle(), &listen, &log_nodes);
        assert!(
            eventually(|| pages.replayed(1).is_some() && pages.replayed(2).is_some()),
            "both ranges are opened: {:?}",
            (pages.failure(1), pages.failure(2))
        );
        let one = compute(1, &log_nodes, &listen);
        Started { log_nodes, logs, pages: (pages, page_db, listen), one }
    }

    /// Stops every node.
    fn stop(self) {
        self.one.0.stop();
        drop(self.one.1.close());
        self.pages.0.stop();
        for (node, _) in &self.logs {
            node.stop();
        }
    }
}

/// Makes `db` OWNER's, with MON granted MONITOR, OPS OPERATOR, RA
/// REPLICATION_ADMIN, and PLAIN nothing.
fn users(db: &Database) {
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    for user in ["MON", "OPS", "RA", "PLAIN"] {
        db.create_user(user, b"x").unwrap();
    }
    let s = db.session("OWNER");
    for grant in ["GRANT MONITOR TO MON", "GRANT OPERATOR TO OPS", "GRANT REPLICATION_ADMIN TO RA"] {
        s.run(grant).unwrap();
    }
    s.commit().unwrap();
}

/// What `user` reads of `sql` in `db`, or the code it fails with.
fn read(db: &Database, user: &str, sql: &str) -> Result<Vec<String>, Code> {
    rows(&db.session(user), sql)
}

/// Each log node's row, as `NODE_KIND, NODE_NUMBER, ADDRESS, IS_SELF`
/// shows it, node `me` this node, if any.
fn log_rows(log_nodes: &LogNodes, me: Option<u32>) -> Vec<String> {
    let is = |id: u32| if Some(id) == me { "YES" } else { "NO" };
    log_nodes.iter().map(|(id, address)| format!("LOG,{},{address},{}", id.0, is(id.0))).collect()
}

/// The nodes a node shows, each its kind, number, address and whether
/// it is that node.
const NODES: &str = "SELECT NODE_KIND, NODE_NUMBER, ADDRESS, IS_SELF FROM INFORMATION_SCHEMA.CLUSTER_NODES ORDER BY NODE_KIND, NODE_NUMBER";
/// The lists of ranges the nodes a node shows hold.
const NODE_RANGES: &str = "SELECT DISTINCT RANGES FROM INFORMATION_SCHEMA.CLUSTER_NODES";
/// The ranges a node shows, each its writer, page node and state.
const RANGES: &str = "SELECT RANGE_ID, WRITER_ADDRESS, PAGE_NODE, STATE FROM INFORMATION_SCHEMA.CLUSTER_RANGES ORDER BY RANGE_ID";
/// The tries to serve again that failed in a row of each range a node
/// shows, and the last failure.
const FAILED: &str = "SELECT FAILED_TRIES, LAST_FAILURE FROM INFORMATION_SCHEMA.CLUSTER_RANGES ORDER BY RANGE_ID";
/// The members of each range's group a log node shows.
const GROUPS: &str = "SELECT RANGE_ID, MEMBER FROM INFORMATION_SCHEMA.CLUSTER_LOG_GROUPS ORDER BY RANGE_ID, MEMBER";

/// Verifies: [EXTENSION] RULES.md D3551, D3552, D3553, D3745, D4283. Each kind of node
/// shows the cluster as it knows it. The compute node of range 1 shows
/// the three log nodes and its page node, each holding its range, and
/// itself, and its range serving at its own address under its claim, read
/// from its page node, with the log node that answered its claim as
/// primary, that answer's view, the checkpoint it opened from and the log
/// committed past its claim, and no try to serve again failed. The page
/// node shows the log nodes and itself,
/// each holding both its ranges, and both ranges serving, kept by it,
/// replayed and checkpointed, with no log primary or view and no failed
/// tries, which a page node never makes. Regression
/// test (R-TEST-7): a page node showed the log node that last answered it
/// as primary, which its manual says it does not know. A log node shows the three log nodes, linked
/// to each, holding both ranges, range 1 serving its writer and range 2,
/// which no writer claimed, waiting, and each range's group of three
/// members, a primary of each among them. Only a log node has
/// CLUSTER_LOG_GROUPS, and a database of no cluster has none of the views.
#[test]
fn each_kind_of_node_shows_the_cluster_as_it_knows_it() {
    let scratch = Scratch::new("cluster_shown");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let cluster = Started::new(&scratch, &runtime);
    let (one_db, page_db) = (&cluster.one.1, &cluster.pages.1);
    for db in [one_db, page_db, &cluster.logs[0].1] {
        users(db);
    }
    compute_shows(&cluster);
    page_node_shows(&cluster);
    log_node_shows(&cluster);
    for db in [one_db, page_db] {
        assert!(read(db, "OWNER", GROUPS).is_err(), "only a log node has CLUSTER_LOG_GROUPS");
    }
    let alone = Database::new();
    for view in [NODES, RANGES, GROUPS] {
        assert!(rows(&alone.session("X"), view).is_err(), "a database of no cluster has none: {view}");
    }
    cluster.stop();
}

/// What the compute node of range 1 shows, as the test above says.
fn compute_shows(cluster: &Started) {
    let (one, one_db) = &cluster.one;
    let listen = &cluster.pages.2;
    let mut on_compute = vec!["COMPUTE,NULL,compute1:7400,YES".to_owned()];
    on_compute.extend(log_rows(&cluster.log_nodes, None));
    on_compute.push(format!("PAGES,NULL,{listen},NO"));
    assert_eq!(read(one_db, "OWNER", NODES).unwrap(), on_compute);
    assert_eq!(read(one_db, "OWNER", NODE_RANGES).unwrap(), ["1"]);
    let linked = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_NODES WHERE IS_CONNECTED = 'YES' AND LAST_HEARD_MS IS NOT NULL";
    assert!(read(one_db, "OWNER", linked).unwrap()[0].parse::<u32>().unwrap() >= 2, "a log node and the page node answered it");
    assert_eq!(read(one_db, "OWNER", RANGES).unwrap(), [format!("1,compute1:7400,{listen},SERVING")]);
    let known = "SELECT CLAIM_EPOCH, LOG_PRIMARY BETWEEN 1 AND 3, LOG_VIEW_NUMBER IS NOT NULL, CHECKPOINT_POSITION <= LOG_POSITION, \
                 LOG_POSITION >= CLAIM_EPOCH FROM INFORMATION_SCHEMA.CLUSTER_RANGES";
    assert_eq!(read(one_db, "OWNER", known).unwrap(), [format!("{},TRUE,TRUE,TRUE,TRUE", one.epoch())]);
    assert_eq!(read(one_db, "OWNER", FAILED).unwrap(), ["0,NULL"]);
}

/// What the page node shows, as the test above says.
fn page_node_shows(cluster: &Started) {
    let (page_db, listen) = (&cluster.pages.1, &cluster.pages.2);
    let mut on_pages = log_rows(&cluster.log_nodes, None);
    on_pages.push(format!("PAGES,NULL,{listen},YES"));
    assert_eq!(read(page_db, "OWNER", NODES).unwrap(), on_pages);
    assert_eq!(read(page_db, "OWNER", NODE_RANGES).unwrap(), ["1,2"]);
    assert_eq!(read(page_db, "OWNER", RANGES).unwrap(), [format!("1,NULL,{listen},SERVING"), format!("2,NULL,{listen},SERVING")]);
    let kept = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_RANGES WHERE CHECKPOINT_POSITION IS NOT NULL AND LOG_POSITION IS NOT NULL";
    assert!(eventually(|| read(page_db, "OWNER", kept).is_ok_and(|r| r == ["2"])), "{:?}", read(page_db, "OWNER", kept));
    let primary = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_RANGES WHERE LOG_PRIMARY IS NULL AND LOG_VIEW_NUMBER IS NULL";
    assert_eq!(read(page_db, "OWNER", primary).unwrap(), ["2"], "a page node shows no log primary or view");
    assert_eq!(read(page_db, "OWNER", FAILED).unwrap(), ["NULL,NULL", "NULL,NULL"]);
}

/// What log node 1 shows, as the test above says.
fn log_node_shows(cluster: &Started) {
    let log_db = &cluster.logs[0].1;
    assert_eq!(read(log_db, "OWNER", NODES).unwrap(), log_rows(&cluster.log_nodes, Some(1)));
    assert_eq!(read(log_db, "OWNER", NODE_RANGES).unwrap(), ["1,2"]);
    let up = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_NODES WHERE IS_CONNECTED = 'YES'";
    assert!(eventually(|| read(log_db, "OWNER", up).is_ok_and(|r| r == ["3"])), "{:?}", read(log_db, "OWNER", up));
    let served = || read(log_db, "OWNER", RANGES).unwrap();
    assert!(eventually(|| served() == ["1,compute1:7400,NULL,SERVING", "2,NULL,NULL,WAITING"]), "{:?}", served());
    let members: Vec<String> = [1_u64, 2].iter().flat_map(|r| (1_u32..=3).map(move |m| format!("{r},{m}"))).collect();
    assert_eq!(read(log_db, "OWNER", GROUPS).unwrap(), members);
    let primaries = "SELECT COUNT(DISTINCT RANGE_ID) FROM INFORMATION_SCHEMA.CLUSTER_LOG_GROUPS WHERE ROLE = 'PRIMARY'";
    assert!(eventually(|| read(log_db, "OWNER", primaries).is_ok_and(|r| r == ["2"])), "{:?}", read(log_db, "OWNER", primaries));
}

/// Verifies: [EXTENSION] RULES.md D3551, D3553, D2482, D2955, D3008. The
/// cluster's views show their rows to the owner and a holder of
/// REPLICATION_ADMIN with every address, to a holder of MONITOR and of
/// OPERATOR with every address null, and no row to a user granted none,
/// on a compute node and on a log node.
#[test]
fn the_cluster_views_show_addresses_to_the_owner_alone_of_those_that_see_them() {
    let scratch = Scratch::new("cluster_shown_to");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let cluster = Started::new(&scratch, &runtime);
    let (one_db, log_db) = (&cluster.one.1, &cluster.logs[0].1);
    for db in [one_db, log_db] {
        users(db);
    }
    let addressed = "SELECT COUNT(*), COUNT(ADDRESS) FROM INFORMATION_SCHEMA.CLUSTER_NODES";
    let writers = "SELECT COUNT(*), COUNT(WRITER_ADDRESS), COUNT(PAGE_NODE) FROM INFORMATION_SCHEMA.CLUSTER_RANGES";
    for (user, nodes, ranges) in
        [("OWNER", "5,5", "1,1,1"), ("RA", "5,5", "1,1,1"), ("MON", "5,0", "1,0,0"), ("OPS", "5,0", "1,0,0"), ("PLAIN", "0,0", "0,0,0")]
    {
        assert_eq!(read(one_db, user, addressed).unwrap(), [nodes], "{user}");
        assert_eq!(read(one_db, user, writers).unwrap(), [ranges], "{user}");
    }
    let groups = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_LOG_GROUPS";
    for (user, nodes, seen) in [("OWNER", "3,3", "6"), ("RA", "3,3", "6"), ("MON", "3,0", "6"), ("OPS", "3,0", "6"), ("PLAIN", "0,0", "0")]
    {
        assert_eq!(read(log_db, user, addressed).unwrap(), [nodes], "{user}");
        assert_eq!(read(log_db, user, groups).unwrap(), [seen], "{user}");
    }
    cluster.stop();
}

/// Verifies: [EXTENSION] RULES.md D3550. CREATE DATABASE COPY on a compute
/// node is refused with SQLCODE -900, SQLSTATE 0A000, and no copy is
/// listed, as what the node writes is in memory and a copy made there
/// would be lost. A regression test, as before the refusal the copy was
/// answered made and listed in DATABASE_COPIES, and no file of the
/// cluster named it, so it was gone once the node stopped.
#[test]
fn a_compute_node_refuses_a_copy_of_its_range() {
    let scratch = Scratch::new("cluster_copy");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let cluster = Started::new(&scratch, &runtime);
    let one_db = &cluster.one.1;
    users(one_db);
    let s = one_db.session("OWNER");
    let refused = s.run("CREATE DATABASE COPY 'copies/monday'").unwrap_err();
    assert_eq!((refused.code, refused.sqlstate()), (Code::Unsupported, SqlState::FEATURE_NOT_SUPPORTED), "{refused}");
    assert!(refused.msg.contains("compute node"), "{refused}");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM INFORMATION_SCHEMA.DATABASE_COPIES").unwrap(), ["0"]);
    drop(s);
    cluster.stop();
}
