//! A compute node of several ranges (RULES.md D4120 to D4128), each range
//! a database of its own served beside the node's own, entered by a Hello
//! naming it, its catalog and budget its own, ranges taken and let go while
//! the node runs, and the node's certificate binding each range it writes.

use std::net::TcpStream;
use std::sync::Arc;
use std::thread::JoinHandle;

use tokio::sync::oneshot;

use turborel::db::Database;
use turborel::error::{Code, SqlState};
use turborel::value::{Decimal, Value};
use turborel_client::connection::{Connection, Trust};
use turborel_client::told::Offer;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::tls::pki;

use super::super::logs::LogNode;
use super::super::pages::PageNode;
use super::super::ranged::{Opens, Plain, RangeMaker, RangesNode};
use super::nodes::{LogNodes, log_service, page_node_of};
use super::roled::presenting;
use super::{addresses, configured, eventually, listening_at, node_ports};
use crate::auth::{Authenticator, Trust as Trusted};
use crate::native::Native;
use crate::server::{Protocol, Server};
use crate::settings::cluster::{ADDRESS, CLOSED, LOG_NODES, PAGE_NODES, RANGES, ROLE};
use crate::settings::{PORT, REPLICATION_TLS};

/// Three log nodes and a page node keeping ranges 1, 2 and 3.
pub(super) struct Cluster {
    _scratch: Scratch,
    pub(super) runtime: tokio::runtime::Runtime,
    pub(super) log_nodes: LogNodes,
    logs: Vec<(LogNode, Database)>,
    pages: (PageNode, Database),
    pub(super) listen: String,
}

impl Cluster {
    /// The cluster started, its ranges opened.
    pub(super) fn new(name: &str) -> Cluster {
        let scratch = Scratch::new(name);
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        let ports = node_ports(4);
        let log_nodes = addresses(&ports[..3]);
        let logs = log_service(&scratch, &runtime, &log_nodes);
        let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
        let pages = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1, 2, 3], None));
        for range in 1..=3 {
            assert!(eventually(|| pages.0.replayed(range).is_some()), "range {range} is opened: {:?}", pages.0.failure(range));
        }
        Cluster { _scratch: scratch, runtime, log_nodes, logs, pages, listen }
    }

    /// The node's own database of a compute node writing `ranges`, taking
    /// clients at `port`, owned by OWNER.
    pub(super) fn home(&self, ranges: &str, port: u16) -> Database {
        let listed: Vec<String> = self.log_nodes.iter().map(|(id, at)| format!("{}={at}", id.0)).collect();
        let listed = listed.join(",");
        let address = format!("127.0.0.1:{port}");
        let given = [
            (REPLICATION_TLS, "OFF"),
            (ROLE, "COMPUTE"),
            (RANGES, ranges),
            (LOG_NODES, listed.as_str()),
            (PAGE_NODES, self.listen.as_str()),
            (ADDRESS, address.as_str()),
        ];
        let home = configured(&given);
        home.create_user("OWNER", b"x").unwrap();
        home.set_owner("OWNER").unwrap();
        home
    }

    /// Stops the page node and the log nodes.
    pub(super) fn stop(self) {
        self.pages.0.stop();
        for (node, _) in &self.logs {
            node.stop();
        }
    }
}

/// The maker of the tests' ranges, whose clients are trusted.
pub(super) fn trusting() -> Arc<dyn RangeMaker> {
    Arc::new(Plain::authenticating(Arc::new(|_: &Database| {
        let trusted: Arc<dyn Authenticator> = Arc::new(Trusted);
        Ok(vec![trusted])
    })))
}

/// A server of a node's own database, run on a thread of its own until it
/// is stopped.
pub(super) struct Serving {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Serving {
    /// Stops the server, and waits until it has.
    pub(super) fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        if let Some(stop) = self.stop.take() {
            // The server may have stopped already.
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.halt();
    }
}

/// A server of `home` at `port`, trusting clients of this machine, its
/// node serving its ranges beside it, and the address it listens at.
pub(super) fn served(home: &Database, node: &RangesNode, port: u16) -> (Serving, String) {
    let address = listening_at(&format!("127.0.0.1:{port}"));
    home.set_setting_default(PORT, &Value::Exact(Decimal::new(i128::from(port), 0))).unwrap();
    let mut server = Server::new(home.clone()).unwrap();
    server.add_authenticator(Arc::new(Trusted)).unwrap();
    node.serve(&server.databases()).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        runtime.block_on(async move {
            let native: Arc<dyn Protocol> = Arc::new(Native);
            let endpoints = crate::listening::bind(server.database(), &native).await.unwrap();
            tell.send(()).unwrap();
            server.serve(endpoints, async { drop(stopped.await) }).await;
        });
    });
    told.recv().unwrap();
    (Serving { stop: Some(stop), thread: Some(thread) }, address)
}

/// A connection of APP to `address` offering `offer`, or the SQLSTATE of
/// its refusal and the address it is sent to.
pub(super) fn connected(address: &str, offer: Offer) -> Result<Connection<TcpStream>, (String, Option<String>)> {
    let stream = TcpStream::connect(address).map_err(|e| (e.to_string(), None))?;
    Connection::open_offering(stream, ("APP", &mut Trust), offer)
        .map_err(|refused| (refused.sqlstate.clone(), refused.diagnostics.as_ref().and_then(|told| told.detail.clone())))
}

/// The SQLSTATE `sql` fails with on `c`, or none if it runs and commits.
pub(super) fn ran(c: &mut Connection<TcpStream>, sql: &str) -> Option<String> {
    c.query(sql).and_then(|_| c.query("COMMIT")).err().map(|failed| failed.sqlstate)
}

/// The value `n` of a whole-number setting.
fn bytes(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap(), 0))
}

/// What OWNER sees of the node's ranges on `home`.
pub(super) fn shown(home: &Database) -> Vec<String> {
    rows(&home.session("OWNER"), "SELECT RANGE_ID, STATE FROM INFORMATION_SCHEMA.CLUSTER_RANGES ORDER BY RANGE_ID").unwrap()
}

/// Verifies: [EXTENSION] RULES.md D4120, D4122, D4124, D4128, D4261,
/// D1550, D1551, D38. A compute node writing ranges 1 and 2 serves each as
/// a database of its own. A client naming range 1 writes its table L, and
/// one naming range 2 its table M, neither seeing the other's, and one
/// naming the database NODE enters the node's own database, which holds
/// neither. A Hello naming a range and a database both is refused,
/// SQLSTATE 08004. Range 2's budget, made smaller than it reserves,
/// refuses its pool's growth (SQLCODE -918) while range 1 grows its own
/// and makes its table.
/// CLUSTER.RANGES set to 1,2,3 while the node runs takes range 3 on,
/// served to a client naming it, and set to 2,3 lets range 1 go, a client
/// naming it then sent on (SQLSTATE 08T03), while range 2 serves
/// throughout. The node's own database shows the ranges it writes.
#[test]
fn each_range_is_a_database_of_its_own_taken_and_let_go_while_the_node_runs() {
    let cluster = Cluster::new("ranged_apart");
    let port = node_ports(1)[0];
    let home = cluster.home("1,2", port);
    let node = RangesNode::start(&home, trusting(), cluster.runtime.handle()).unwrap();
    assert_eq!(node.ranges(), [1, 2]);
    let (server, at) = served(&home, &node, port);
    let (one, two) = (node.database(1).unwrap(), node.database(2).unwrap());
    one.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE L (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    two.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE M (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let mut c1 = connected(&at, Offer::default().range(1)).unwrap();
    let mut c2 = connected(&at, Offer::default().range(2)).unwrap();
    assert_eq!(ran(&mut c1, "INSERT INTO L VALUES (1)"), None, "range 1 writes L");
    assert_eq!(ran(&mut c2, "INSERT INTO M VALUES (2)"), None, "range 2 writes M");
    assert!(ran(&mut c1, "INSERT INTO M VALUES (1)").is_some(), "range 1 has no M");
    assert!(ran(&mut c2, "INSERT INTO L VALUES (2)").is_some(), "range 2 has no L");
    let mut own = connected(&at, Offer::default().database("NODE")).unwrap();
    assert!(ran(&mut own, "INSERT INTO L VALUES (3)").is_some(), "the node's own database holds no range's table");
    let both = connected(&at, Offer::default().range(1).database("RANGE_1")).err();
    assert_eq!(both.map(|(state, _)| state), Some("08004".to_owned()), "a range and a database both");

    budgets_apart((&one, &two), &mut c1);
    taken_and_let_go(&home, &node, &at, &mut c2);
    server.stop();
    node.stop();
    cluster.stop();
}

/// Range 2's budget, of `two`, made smaller than what its pool and cache
/// reserve, refuses its pool's growth (SQLCODE -918), while range 1, of
/// `one`, grows its own, and its statement on `c1` runs.
fn budgets_apart((one, two): (&Database, &Database), c1: &mut Connection<TcpStream>) {
    const MIB: usize = 1 << 20;
    two.set_setting("STORAGE.POOL_BYTES", &bytes(MIB)).unwrap();
    two.set_setting("MEMORY.BUDGET_BYTES", &bytes(3 * MIB)).unwrap();
    let refused = two.set_setting("STORAGE.POOL_BYTES", &bytes(4 * MIB)).unwrap_err();
    assert_eq!((refused.code, refused.sqlstate()), (Code::Resources, SqlState::RESOURCES), "range 2's budget refuses it: {refused}");
    one.set_setting("STORAGE.POOL_BYTES", &bytes(4 * MIB)).unwrap();
    assert_eq!(ran(c1, "CREATE TABLE T (K INTEGER)"), None, "range 1's budget is its own");
}

/// `home`'s node, served at `at`, takes range 3 on and lets range 1 go as
/// CLUSTER.RANGES changes, range 2 serving its connection `c2` throughout.
/// Its budget, made smaller than its pool, holds no new connection's floor
/// (RULES.md D3910), so the connection it had serves on.
fn taken_and_let_go(home: &Database, node: &RangesNode, at: &str, c2: &mut Connection<TcpStream>) {
    home.set_setting(RANGES, &Value::Char("1,2,3".into())).unwrap();
    assert!(eventually(|| node.ranges() == [1, 2, 3]), "range 3 is taken on: {:?}", node.ranges());
    // A range is held as it opens, and served a moment after.
    let three = || connected(at, Offer::default().range(3)).is_ok_and(|mut c| ran(&mut c, "VALUES 1").is_none());
    assert!(eventually(three), "range 3 served");
    home.set_setting(RANGES, &Value::Char("2,3".into())).unwrap();
    assert!(eventually(|| node.ranges() == [2, 3]), "range 1 is let go: {:?}", node.ranges());
    let sent = || connected(at, Offer::default().range(1)).err().is_some_and(|(state, _)| state == "08T03");
    assert!(eventually(sent), "a client naming range 1 is sent on");
    assert_eq!(ran(c2, "INSERT INTO M VALUES (3)"), None, "range 2 serves on");
    assert_eq!(shown(home), ["2,SERVING", "3,SERVING"]);
}

/// What `opens` makes of a range, a refusal naming it, as no range is
/// opened by the test of the node's certificate.
fn refusing() -> Opens {
    Arc::new(|_: &Database, range: u64| Err(turborel::error::SqlError::new(Code::Api, format!("[EXTENSION] opened {range}"))))
}

/// Verifies: [EXTENSION] RULES.md D4126, D3760, D3761. A compute node
/// CLOSED opens a range only if its own certificate binds it, as it starts
/// and as a range is taken on while it runs, by one check. A certificate
/// of role compute binding range 1 lets range 1 be opened and refuses
/// range 2, SQLSTATE 28T02 naming it, and the node's start refuses
/// CLUSTER.RANGES naming 1 and 2. One binding both ranges opens each.
#[test]
fn a_closed_nodes_certificate_binds_each_range_it_writes() {
    let authority = pki("ranged-closed");
    let node_of = |uris: &[&str], ranges: &str| {
        let db = presenting(&authority, "ranged", uris, CLOSED);
        db.set_setting(ROLE, &Value::Char("COMPUTE".into())).unwrap();
        db.set_setting(RANGES, &Value::Char(ranges.into())).unwrap();
        db
    };
    let opened = |db: &Database| RangesNode::over(db, trusting(), refusing()).unwrap().opened_all().unwrap_err();
    let one = ["turborel:role:compute", "turborel:range:1"];
    assert!(opened(&node_of(&one, "1")).msg.contains("opened 1"), "range 1 is bound");
    let unbound = opened(&node_of(&one, "2"));
    assert_eq!((unbound.code, unbound.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND), "{unbound}");
    assert!(unbound.msg.contains("range 2"), "{unbound}");
    let runtime = crate::runtime::runtime(Some(1)).unwrap();
    let started = crate::cluster::start(&node_of(&one, "1,2"), std::path::Path::new(""), runtime.handle()).err().unwrap();
    assert_eq!(started.sqlstate(), SqlState::RANGE_NOT_BOUND, "{started}");
    let both = ["turborel:role:compute", "turborel:range:1", "turborel:range:2"];
    assert!(opened(&node_of(&both, "2,1")).msg.contains("opened 2"), "range 2 is bound");
}

/// Verifies: [EXTENSION] RULES.md D4125, D4103, D4105. A range's database
/// is given the node's settings of where and how the server takes
/// connections as the node's, SERVER.PORT shown NODE there as on the
/// node's own database, and the default the program gives SERVER.TLS_KEY
/// from the files `tls init` wrote as that default, so the range's links
/// present the node's own key. A database setting the node's own database
/// holds, SERVER.SHUTDOWN_TIMEOUT_MS, is the node's database's alone. The
/// port taken out of the node is put back to its default in the range.
#[test]
fn a_range_takes_the_nodes_own_settings_of_how_it_serves() {
    use turborel::settings::Source;
    let made = || {
        let db = Database::new();
        crate::settings::declare(&db).unwrap();
        db
    };
    let (home, range) = (made(), made());
    let shown = |db: &Database, name: &str| {
        let l = db.settings().unwrap().into_iter().find(|l| l.definition.name == name).unwrap();
        (l.value.to_string(), l.source)
    };
    home.set_setting(PORT, &Value::Exact(Decimal::new(7501, 0))).unwrap();
    home.set_setting_default(crate::settings::TLS_KEY, &Value::Char("/node/tls/key.pem".into())).unwrap();
    home.set_setting(crate::settings::SHUTDOWN_TIMEOUT_MS, &Value::Exact(Decimal::new(5000, 0))).unwrap();
    super::super::ranged::given(&home, &range).unwrap();
    assert_eq!(shown(&range, PORT), ("7501".to_owned(), Source::Node));
    assert_eq!(shown(&range, crate::settings::TLS_KEY), ("/node/tls/key.pem".to_owned(), Source::Default));
    let timeout = (crate::settings::DEFAULT_SHUTDOWN_TIMEOUT_MS.to_string(), Source::Default);
    assert_eq!(shown(&range, crate::settings::SHUTDOWN_TIMEOUT_MS), timeout, "the node's database's alone");
    home.reset_setting(PORT).unwrap();
    super::super::ranged::given(&home, &range).unwrap();
    assert_eq!(shown(&range, PORT), ("7422".to_owned(), Source::Default));
}
