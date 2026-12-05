//! Copies of a range as of a point, each a range of its own (RULES.md
//! D3730 to D3732, D3737, D3738), a copy cut short undone and made again
//! (RULES.md D3731), and each range's own keep and bytes (RULES.md D3733
//! to D3736), on three log nodes and a page node in one process.

use std::time::Duration;

use turborel::db::Database;
use turborel::error::{Code, SqlState};
use turborel::value::Value;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::client::LogClient;
use super::super::compute::ComputeNode;
use super::super::logs::LogNode;
use super::super::pages::copy_cut::{self, Step};
use super::super::pages::{PageNode, range_path};
use super::nodes::{LogNodes, TICK, compute, page_node_of};
use super::{addresses, eventually, listening_at, log_node, node_ports};
use crate::settings::cluster::RANGE_KEEP_SECONDS;

/// Three log nodes and a page node keeping `ranges`, its store in its
/// scratch directory.
struct Cluster {
    scratch: Scratch,
    runtime: tokio::runtime::Runtime,
    log_nodes: LogNodes,
    logs: Vec<(LogNode, Database)>,
    listen: String,
    pages: PageNode,
    page_db: Database,
}

impl Cluster {
    /// The cluster, its files in a scratch directory named `name`.
    fn new(name: &str, ranges: &[u64]) -> Cluster {
        let scratch = Scratch::new(name);
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        let ports = node_ports(4);
        let log_nodes = addresses(&ports[..3]);
        let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
        let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
        let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (ranges, None));
        for range in ranges {
            assert!(eventually(|| pages.replayed(*range).is_some()), "range {range} is opened: {:?}", pages.failure(*range));
        }
        Cluster { scratch, runtime, log_nodes, logs, listen, pages, page_db }
    }

    /// The page node stopped and started again over the same store, as
    /// after a crash, keeping `ranges`, at an address of its own.
    fn restart_pages(&mut self, ranges: &[u64]) {
        self.pages.stop();
        drop(self.page_db.close());
        self.listen = listening_at(&format!("127.0.0.1:{}", node_ports(1)[0]));
        let (pages, page_db) = page_node_of(&self.scratch, self.runtime.handle(), (&self.listen, &self.log_nodes), (ranges, None));
        (self.pages, self.page_db) = (pages, page_db);
    }

    /// A compute node writing `range`, its database's owner OWNER.
    fn writer(&self, range: u64) -> (ComputeNode, Database) {
        let (node, db) = compute(range, &self.log_nodes, &self.listen);
        owned(&db);
        (node, db)
    }

    /// Stops every node.
    fn stop(self) {
        self.pages.stop();
        for (node, _) in &self.logs {
            node.stop();
        }
    }
}

/// Makes OWNER, of the verifier `x`, the owner of `db`, if it has none.
fn owned(db: &Database) {
    if db.create_user("OWNER", b"x").is_ok() {
        db.set_owner("OWNER").unwrap();
    }
}

/// Commits `values` into APP.T of `db`, made if `make`.
fn committed(db: &Database, make: bool, values: &[i64]) {
    if make {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    }
    let s = db.session("APP");
    for k in values {
        s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
    }
    s.commit().unwrap();
}

/// The rows of APP.T in `db`, in order, if it can be read.
fn held(db: &Database) -> Option<Vec<String>> {
    rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").ok()
}

/// What OWNER's `sql` on `db` does.
fn as_owner(db: &Database, sql: &str) -> turborel::error::Result<()> {
    let s = db.session("OWNER");
    s.run(sql).map(|_| ())
}

/// Stops `node` and closes `db`.
fn stopped((node, db): (ComputeNode, Database)) {
    node.stop();
    drop(db.close());
}

/// Verifies: [EXTENSION] RULES.md D3730, D3732, D3737, D3738. CREATE
/// DATABASE COPY on range 1's compute node, naming `range` and a number,
/// makes that range a copy of range 1 as of the log's end, a position, a
/// restore point the compute node made and a time. The page node keeps
/// each, naming it in its CLUSTER.RANGES, and each has a group of its own
/// on every log node. A compute node of each holds the rows committed by
/// its point and none after, reading the pages it shares with range 1, and
/// writes on apart from it. A copy of a copy is a range too. A copy as a
/// range there already, or of a directory that is no range's, is refused,
/// the latter with SQLSTATE 0A000 as before. Range 1 is not dropped while
/// it has copies; a copy dropped lets go of its pin, and range 1 is then
/// dropped.
#[test]
fn a_range_is_copied_as_a_range_as_of_each_kind_of_point() {
    let c = Cluster::new("ranges_copied", &[1]);
    let one = c.writer(1);
    committed(&one.1, true, &[1, 2]);
    let at = one.1.create_restore_point("TWO").unwrap();
    let created = rows(&one.1.session("OWNER"), "SELECT CAST(CREATED AS TIMESTAMP(6)) FROM INFORMATION_SCHEMA.RESTORE_POINTS").unwrap();
    std::thread::sleep(Duration::from_millis(5));
    committed(&one.1, false, &[3]);
    let points = ["", &format!("AS OF POSITION {}", at.0), "AS OF RESTORE POINT TWO", &format!("AS OF TIMESTAMP '{}'", created[0])];
    for (range, point) in (7_u64..).zip(points) {
        copied(&c, &one.1, range, point);
    }
    let named = crate::settings::text(&c.page_db, crate::settings::cluster::RANGES);
    assert_eq!(named, "1,7,8,9,10", "the page node names each copy");
    let seven = c.writer(7);
    assert_eq!(held(&seven.1).unwrap(), ["1", "2", "3"], "as of the log's end");
    for range in 8..=10 {
        let copy = c.writer(range);
        assert_eq!(held(&copy.1).unwrap(), ["1", "2"], "range {range} as of its point");
        stopped(copy);
    }
    committed(&seven.1, false, &[70]);
    committed(&one.1, false, &[4]);
    assert_eq!(held(&seven.1).unwrap(), ["1", "2", "3", "70"], "the copy writes apart");
    assert_eq!(held(&one.1).unwrap(), ["1", "2", "3", "4"], "and its parent too");
    as_owner(&seven.1, "CREATE DATABASE COPY 'range11'").unwrap();
    let eleven = c.writer(11);
    assert_eq!(held(&eleven.1).unwrap(), ["1", "2", "3", "70"], "a copy of a copy");
    stopped(eleven);
    refused_then_dropped(&c, one, seven);
    c.stop();
}

/// Range `range` made a copy of `db`'s range as of `point`, kept by the
/// page node with a group of its own on every log node.
fn copied(c: &Cluster, db: &Database, range: u64, point: &str) {
    as_owner(db, &format!("CREATE DATABASE COPY 'range{range}' {point}")).unwrap();
    assert!(eventually(|| c.pages.replayed(range).is_some()), "range {range} is kept: {:?}", c.pages.failure(range));
    assert!(c.logs.iter().all(|(node, _)| node.groups().contains(&range)), "range {range} has its own group");
}

/// Of range 1's writer `one` and its copy range 7's `seven`, a copy as a
/// range kept already and one named by no range refused, range 1 not
/// dropped while ranges 7 to 11 are its copies, and dropped after them.
fn refused_then_dropped(c: &Cluster, one: (ComputeNode, Database), seven: (ComputeNode, Database)) {
    let again = as_owner(&one.1, "CREATE DATABASE COPY 'range7'").unwrap_err();
    assert!(again.msg.contains("kept by this page node already"), "{again}");
    let local = as_owner(&one.1, "CREATE DATABASE COPY 'copies/monday'").unwrap_err();
    assert_eq!((local.code, local.sqlstate()), (Code::Unsupported, SqlState::FEATURE_NOT_SUPPORTED), "{local}");

    let kept_copies = |range: u64| c.pages.database(range).map(|db| db.copies().unwrap().len());
    let parent = c.pages.database(7).unwrap().copies().unwrap();
    assert_eq!(parent[0].parent, range_path(1), "range 7 is a copy of range 1");
    let refused = c.pages.drop_range(1).unwrap_err();
    assert!(refused.msg.contains("dropped first"), "{refused}");
    stopped(seven);
    for range in [11, 7, 8, 9, 10] {
        assert!(c.pages.drop_range(range).unwrap(), "range {range} is dropped");
    }
    assert_eq!(kept_copies(1), Some(0), "every pin is let go");
    assert!(c.pages.drop_range(1).unwrap(), "range 1 is dropped after its copies");
    stopped(one);
}

/// Verifies: [EXTENSION] RULES.md D3731. A copy of range 1 cut short at
/// each step, as a crash leaves it, once the parent made it in the store,
/// once it was settled, and once its group held its records, is no range
/// any node opens: a compute node finds no writer's range, and the page
/// node started again and naming it refuses it. Asked again, the copy cut
/// short is undone, its group dropped and its space removed with its pin,
/// and the copy is made whole and holds the rows.
#[test]
fn a_copy_cut_short_is_undone_and_made_again() {
    let mut c = Cluster::new("ranges_copy_cut", &[1]);
    let one = c.writer(1);
    committed(&one.1, true, &[1, 2]);
    for (range, step) in [(21_u64, Step::Branched), (22, Step::Settled), (23, Step::Logged)] {
        copy_cut::at(range, step);
        let cut = as_owner(&one.1, &format!("CREATE DATABASE COPY 'range{range}'")).unwrap_err();
        assert!(cut.msg.contains("cut short"), "{step:?}: {cut}");
        assert_eq!(c.pages.replayed(range), None, "{step:?}: not kept");
    }
    stopped(one);
    c.restart_pages(&[1, 23]);
    assert!(eventually(|| c.pages.failure(23).is_some()), "the page node refuses a copy cut short");
    assert!(c.pages.failure(23).unwrap().contains("cut short"), "{:?}", c.pages.failure(23));
    c.pages.let_go(23);
    c.page_db.set_setting(crate::settings::cluster::RANGES, &Value::Char("1".into())).unwrap();
    assert!(eventually(|| c.pages.replayed(1).is_some()), "range 1 is opened again: {:?}", c.pages.failure(1));
    let writer = c.writer(1);
    for range in [21_u64, 22, 23] {
        as_owner(&writer.1, &format!("CREATE DATABASE COPY 'range{range}'")).unwrap();
        let copy = c.writer(range);
        assert_eq!(held(&copy.1).unwrap(), ["1", "2"], "range {range} made again whole");
        stopped(copy);
    }
    assert_eq!(c.pages.database(1).unwrap().copies().unwrap().len(), 3, "one pin each, none left of the copies cut short");
    stopped(writer);
    c.stop();
}

/// The checkpoints a page node keeps of `range`, as its view shows its
/// keep and its bytes: KEEP_SECONDS, whether CURRENT_BYTES is past zero,
/// and RETAINED_BYTES.
fn kept_shown(db: &Database, range: u64) -> Vec<String> {
    let sql =
        format!("SELECT KEEP_SECONDS, CURRENT_BYTES > 0, RETAINED_BYTES FROM INFORMATION_SCHEMA.CLUSTER_RANGES WHERE RANGE_ID = {range}");
    rows(&db.session("OWNER"), &sql).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3733, D3734, D3735, D3736. A page node
/// keeping ranges 1 and 2 keeps range 2's checkpoints for the one second
/// CLUSTER.RANGE_KEEP_SECONDS names, set while it runs, and range 1's for
/// CLUSTER.KEEP_SECONDS's hour. After checkpoints a second apart, its
/// sweep has let range 2's older checkpoints go, none of its history kept,
/// and kept range 1's, whose history holds bytes; the floor told the log
/// nodes of range 2 is past range 1's. CLUSTER_RANGES shows each keep, the
/// bytes of each range's files and of its history. On a compute node they
/// are null, and RETAINED_HISTORY shows no store's bytes, COUNTED, as its
/// store keeps none of the range's history. A keep that names no range is
/// refused.
#[test]
fn a_sweep_keeps_each_ranges_checkpoints_for_its_own_keep() {
    let c = Cluster::new("ranges_kept", &[1, 2]);
    owned(&c.page_db);
    let s = c.page_db.session("OWNER");
    s.run(&format!("SET DATABASE {RANGE_KEEP_SECONDS} = 'x=1'")).unwrap();
    assert_eq!(super::super::range_keeps(&c.page_db).unwrap_err().code, Code::Api, "a keep that names no range is refused");
    s.run(&format!("SET DATABASE {RANGE_KEEP_SECONDS} = '2=1'")).unwrap();
    drop(s);
    let writers: Vec<_> = [1_u64, 2].iter().map(|range| c.writer(*range)).collect();
    for (_, db) in &writers {
        committed(db, true, &[0]);
    }
    // Four rounds a second apart, each a commit followed and checkpointed.
    for round in 1..=4_i64 {
        for (range, (_, db)) in (1_u64..).zip(&writers) {
            committed(db, false, &[round]);
            let count = || c.pages.database(range).and_then(|p| rows(&p.session("APP"), "SELECT COUNT(*) FROM T").ok());
            let want = vec![round.saturating_add(1).to_string()];
            assert!(eventually(|| count() == Some(want.clone())), "range {range} follows");
            c.pages.database(range).unwrap().checkpoint().unwrap();
        }
        if round < 4 {
            std::thread::sleep(Duration::from_millis(1_100));
        }
    }
    let one = kept_shown(&c.page_db, 1);
    assert!(one[0].starts_with("3600,TRUE,"), "{one:?}");
    assert!(one[0].rsplit(',').next().unwrap().parse::<u64>().unwrap() > 0, "range 1 keeps its history: {one:?}");
    assert_eq!(kept_shown(&c.page_db, 2), ["1,TRUE,0"], "range 2 keeps none past its second");
    let floor = |range: u64| LogClient::new(range, &c.log_nodes, None, (TICK.saturating_mul(100), TICK)).status().unwrap().floor;
    assert!(eventually(|| floor(2) > floor(1)), "range 2's floor rose past range 1's: {:?}", (floor(1), floor(2)));

    let (_, compute_db) = &writers[0];
    let on_compute = "SELECT KEEP_SECONDS, CURRENT_BYTES, RETAINED_BYTES FROM INFORMATION_SCHEMA.CLUSTER_RANGES";
    assert_eq!(rows(&compute_db.session("OWNER"), on_compute).unwrap(), ["NULL,NULL,NULL"]);
    let history = "SELECT CHECKPOINT_BYTES, PAGE_VERSION_BYTES, COUNTED FROM INFORMATION_SCHEMA.RETAINED_HISTORY";
    assert_eq!(rows(&compute_db.session("OWNER"), history).unwrap(), ["NULL,NULL,YES"], "a compute node keeps no history");
    assert_eq!(rows(&c.page_db.session("OWNER"), history).unwrap(), ["NULL,NULL,YES"], "a page node's own database is in no store");
    for writer in writers {
        stopped(writer);
    }
    c.page_db.set_setting(RANGE_KEEP_SECONDS, &Value::Char(String::new().into())).unwrap();
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3734. A range's floor is the start of
/// the oldest checkpoint taken within its keep of the newest, so one kept
/// past it, as for a copy, holds no record; with none kept it is zero.
#[test]
fn a_floor_passes_checkpoints_kept_only_for_copies() {
    use turborel::disk::store::KeptCheckpoint;
    let at = |start: u64, taken_seconds: i64| KeptCheckpoint {
        through: start.saturating_add(1),
        start,
        wall: 0,
        manifest: start,
        taken: taken_seconds.saturating_mul(1_000_000),
    };
    let held = [at(10, 0), at(20, 100), at(30, 150)];
    assert_eq!(super::super::pages::floor_of(&held, 60), 20, "the copy's checkpoint, older than the keep, holds nothing");
    assert_eq!(super::super::pages::floor_of(&held, 150), 10, "within the keep, it holds its start");
    assert_eq!(super::super::pages::floor_of(&held, 1), 30);
    assert_eq!(super::super::pages::floor_of(&[], 60), 0);
}
