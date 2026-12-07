//! A range restored in place as of a point (RULES.md D3750 to D3754), on
//! three log nodes and a page node in one process: each kind of point, the
//! writer's and a follower's sessions ended, the points refused, the
//! range's bounds changed since the point, and a restore cut short at each
//! step finished whole.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use turborel::db::Database;
use turborel::diagnostics::{Diagnostics, Event};
use turborel::error::{Code, SqlState};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::compute::{ComputeNode, join_held};
use super::super::follower::{FollowConfig, FollowerNode};
use super::super::logs::LogNode;
use super::super::pages::PageNode;
use super::super::pages::restore_cut::{self, Step};
use super::nodes::{LogNodes, TICK, compute, compute_config, page_node_of};
use super::{addresses, eventually, listening_at, log_node, node_ports};

/// Three log nodes and a page node keeping one range, its store in its
/// scratch directory.
struct Cluster {
    scratch: Scratch,
    runtime: tokio::runtime::Runtime,
    log_nodes: LogNodes,
    logs: Vec<(LogNode, Database)>,
    listen: String,
    pages: PageNode,
    page_db: Database,
    range: u64,
    failed: Arc<Mutex<Vec<String>>>,
}

/// The failures a writer tells, as its joins after a restore fail.
struct Failures(Arc<Mutex<Vec<String>>>);

impl Diagnostics for Failures {
    fn event(&self, event: &Event) {
        if let Event::Failed(e) = event {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(e.to_string());
        }
    }
}

impl Cluster {
    /// The cluster keeping `range`, its files in a scratch directory named
    /// `name`.
    fn new(name: &str, range: u64) -> Cluster {
        let scratch = Scratch::new(name);
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        let ports = node_ports(4);
        let log_nodes = addresses(&ports[..3]);
        let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
        let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
        let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[range], None));
        assert!(eventually(|| pages.replayed(range).is_some()), "range {range} is opened: {:?}", pages.failure(range));
        let failed = Arc::default();
        Cluster { scratch, runtime, log_nodes, logs, listen, pages, page_db, range, failed }
    }

    /// The page node stopped and started again over the same store, as
    /// after a crash, at an address of its own, which the compute node
    /// and follower find again as their page node's list names none other.
    fn restart_pages(&mut self) {
        self.pages.stop();
        drop(self.page_db.close());
        let (pages, page_db) = page_node_of(&self.scratch, self.runtime.handle(), (&self.listen, &self.log_nodes), (&[self.range], None));
        (self.pages, self.page_db) = (pages, page_db);
    }

    /// A compute node writing the range, its database's owner OWNER.
    fn writer(&self) -> (ComputeNode, Database) {
        let (node, db) = compute(self.range, &self.log_nodes, &self.listen);
        owned(&db);
        db.set_diagnostics(Box::new(Failures(Arc::clone(&self.failed)))).unwrap();
        (node, db)
    }

    /// What the writers told failed so far.
    fn failed(&self) -> Vec<String> {
        self.failed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// A follower of the range.
    fn follower(&self) -> (FollowerNode, Database) {
        let db = super::configured(&[(crate::settings::REPLICATION_TLS, "OFF")]);
        let config = compute_config(self.range, &self.log_nodes, &self.listen);
        (FollowerNode::start(&db, &config, (&FollowConfig::default(), None)).unwrap(), db)
    }

    /// What the range's log and its page node say of it, as a failure
    /// tells it.
    fn told(&self) -> String {
        let client = super::super::client::LogClient::new(self.range, &self.log_nodes, None, (std::time::Duration::from_secs(5), TICK));
        let applied = self.pages.database(self.range).map(|db| db.applied_position());
        format!("the log {:?}, the page node through {:?} applied {applied:?}", client.status(), self.pages.replayed(self.range))
    }

    /// Stops every node.
    fn stop(self) {
        self.pages.stop();
        for (node, _) in &self.logs {
            node.stop();
        }
    }
}

/// Makes OWNER `db`'s owner, unless it has one already.
fn owned(db: &Database) {
    if db.create_user("OWNER", b"x").is_ok() {
        db.set_owner("OWNER").unwrap();
    }
}

/// The state OWNER, `db`'s owner, reads of range `range` in
/// CLUSTER_RANGES of `db`. No row reads as empty, and a read that fails as
/// its code.
fn state_of(db: &Database, range: u64) -> String {
    let sql = format!("SELECT STATE FROM INFORMATION_SCHEMA.CLUSTER_RANGES WHERE RANGE_ID = {range}");
    rows(&db.session("OWNER"), &sql).map_or_else(|code| format!("{code:?}"), |states| states.join(","))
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

/// How long a writer is given to join a range its page node finishes
/// restoring as it starts again: the pins it asks meanwhile wait out the
/// node's patience, thirty seconds, before it asks again.
const JOINING: std::time::Duration = std::time::Duration::from_secs(120);

/// Whether `done` comes true within `wait`.
fn within(wait: std::time::Duration, mut done: impl FnMut() -> bool) -> bool {
    let began = std::time::Instant::now();
    while began.elapsed() < wait {
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    done()
}

/// Why APP.T of `db` cannot be read, or that it can.
fn unread(db: &Database) -> String {
    rows(&db.session("APP"), "SELECT K FROM T").map_or_else(|e| format!("{e:?}"), |_| "it is read".to_owned())
}

/// The rows `values` hold, as `held` reads them.
fn as_held(values: &[i64]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

/// What OWNER's `sql` on `db` does.
fn as_owner(db: &Database, sql: &str) -> turborel::error::Result<()> {
    db.session("OWNER").run(sql).map(|_| ())
}

/// The restore of `db`'s range `range` as of `point`, by OWNER.
fn restore(db: &Database, range: u64, point: &str) -> turborel::error::Result<()> {
    as_owner(db, &format!("ALTER RANGE {range} RESTORE AS OF {point}"))
}

/// Verifies: [EXTENSION] RULES.md D3750, D3751, D3753. ALTER RANGE on a
/// range's compute node restores the range in place as of a position, a
/// restore point and a time: the writer holds the rows committed by the
/// point and none after, and writes on, and a follower follows the
/// restored range. A session of the writer with a transaction open, and
/// one of the follower, are refused from then on with SQLSTATE 08006, the
/// transaction rolled back. A point the restore undid is refused with
/// SQLSTATE TBB02, as is a position past the log's end and a time to come;
/// a restore point made before the restore is restored still.
#[test]
fn a_range_is_restored_in_place_as_of_each_kind_of_point() {
    let c = Cluster::new("ranges_restored", 31);
    let one = c.writer();
    let (follower, follower_db) = c.follower();
    committed(&one.1, true, &[1, 2]);
    let two = one.1.create_restore_point("TWO").unwrap();
    let created = rows(&one.1.session("OWNER"), "SELECT CAST(CREATED AS TIMESTAMP(6)) FROM INFORMATION_SCHEMA.RESTORE_POINTS").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    committed(&one.1, false, &[3]);
    one.1.create_restore_point("THREE").unwrap();
    assert!(eventually(|| held(&follower_db) == Some(as_held(&[1, 2, 3]))), "the follower follows");
    let open = one.1.session("APP");
    open.run("INSERT INTO T VALUES (9)").unwrap();
    let following = follower_db.session("APP");
    rows(&following, "SELECT K FROM T").unwrap();

    restore(&one.1, 31, &format!("POSITION {}", two.0)).unwrap();
    let restored = eventually(|| held(&one.1) == Some(as_held(&[1, 2])));
    assert!(restored, "as of the position, 3 and the open 9 gone: {}, {:?}", unread(&one.1), c.failed());
    let ended = open.run("SELECT K FROM T").unwrap_err();
    assert_eq!((ended.code, ended.sqlstate()), (Code::Connection, SqlState::CONNECTION_FAILURE), "{ended}");
    committed(&one.1, false, &[4]);
    assert!(
        eventually(|| held(&follower_db) == Some(as_held(&[1, 2, 4]))),
        "the follower follows the restored range: {:?}",
        held(&follower_db)
    );
    assert_eq!(rows(&following, "SELECT K FROM T").unwrap_err(), Code::Connection, "the follower's session ended");

    let undone = restore(&one.1, 31, "RESTORE POINT THREE").unwrap_err();
    assert_eq!(undone.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "{undone}");
    assert!(undone.msg.contains("undone"), "{undone}");
    for (point, why) in [("POSITION 999999999", "past the log's end"), ("TIMESTAMP '2999-01-01 00:00:00'", "a time to come")] {
        let refused = restore(&one.1, 31, point).unwrap_err();
        assert_eq!(refused.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "{why}: {refused}");
    }
    assert!(eventually(|| held(&one.1) == Some(as_held(&[1, 2, 4]))), "a refused restore changes nothing: {}", unread(&one.1));
    restore(&one.1, 31, "RESTORE POINT TWO").unwrap();
    assert!(eventually(|| held(&one.1) == Some(as_held(&[1, 2]))), "as of the restore point made before: {}", unread(&one.1));
    committed(&one.1, false, &[5]);
    restore(&one.1, 31, &format!("TIMESTAMP '{}'", created[0])).unwrap();
    assert!(eventually(|| held(&one.1) == Some(as_held(&[1, 2]))), "as of the time: {}", unread(&one.1));
    assert!(eventually(|| held(&follower_db) == Some(as_held(&[1, 2]))), "the follower follows each: {:?}", held(&follower_db));
    follower.stop();
    drop(follower_db.close());
    one.0.stop();
    drop(one.1.close());
    c.stop();
}

/// Each of `read` until `done`, once as it changes, read every two
/// milliseconds.
fn changes_until<T: PartialEq>(done: &AtomicBool, mut read: impl FnMut() -> T) -> Vec<T> {
    let mut seen: Vec<T> = Vec::new();
    while !done.load(Ordering::Acquire) {
        let now = read();
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    seen
}

/// Verifies: [EXTENSION] RULES.md D3552, D3752, D4100, D4101, D4102. Read again
/// and again while ALTER RANGE restores the range in place, CLUSTER_RANGES
/// on the page node shows it SERVING, then RESTORING from the restore's
/// decision until the range opens again, with no other state and never
/// without its row between, and then SERVING. The compute node writes the
/// range, then none while it is restored, and then the range again, so a
/// connection naming the range is sent on meanwhile, not served (D4100).
/// It shows SERVING, RESTORING and SERVING, and its reads are answered,
/// as it held the range and then as restored, or refused with a
/// connection's failure while it opens the range again, never held and
/// never failed otherwise (D4102).
///
/// Regression test (R-TEST-7). The view's state column was too short for
/// RESTORING, so its read failed with SQLSTATE TB910 on either node while
/// the range was restored, and the page node let the range go and took it
/// on again to finish the restore, showing it WAITING, or with no row,
/// while it opened again.
#[test]
fn a_page_node_shows_its_range_restoring_until_it_opens_again() {
    let c = Cluster::new("ranges_restoring", 37);
    let one = c.writer();
    committed(&one.1, true, &[1, 2]);
    let two = one.1.create_restore_point("TWO").unwrap();
    committed(&one.1, false, &[3]);
    owned(&c.page_db);
    assert_eq!(state_of(&c.page_db, 37), "SERVING");
    let done = AtomicBool::new(false);
    let (paged, (written, computed, read)) = std::thread::scope(|scope| {
        let paged = scope.spawn(|| changes_until(&done, || state_of(&c.page_db, 37)));
        let written = scope.spawn(|| changes_until(&done, || one.1.written_range()));
        let computed = scope.spawn(|| changes_until(&done, || state_of(&one.1, 37)));
        let read = scope.spawn(|| {
            changes_until(&done, || {
                rows(&one.1.session("APP"), "SELECT COUNT(*) FROM T").map_or_else(|code| format!("{code:?}"), |n| n.join(","))
            })
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        restore(&one.1, 37, &format!("POSITION {}", two.0)).unwrap();
        let restored = eventually(|| held(&one.1) == Some(as_held(&[1, 2])));
        std::thread::sleep(std::time::Duration::from_millis(50));
        done.store(true, Ordering::Release);
        assert!(restored, "as of the position: {}, {:?}", unread(&one.1), c.failed());
        (paged.join().unwrap(), (written.join().unwrap(), computed.join().unwrap(), read.join().unwrap()))
    });
    assert_eq!(paged, ["SERVING", "RESTORING", "SERVING"], "the page node's states");
    assert_eq!(written, [Some(37), None, Some(37)], "the range the compute node writes");
    let mut shown: Vec<&String> = computed.iter().filter(|state| *state != "Connection").collect();
    shown.dedup();
    assert_eq!(shown, ["SERVING", "RESTORING", "SERVING"], "the compute node's states, each read refused while it opens again");
    let answered = read.iter().all(|got| ["3", "2", "Connection"].contains(&got.as_str()));
    assert!(
        answered && read.first().is_some_and(|n| n == "3") && read.last().is_some_and(|n| n == "2"),
        "the compute node's reads {read:?}"
    );
    one.0.stop();
    drop(one.1.close());
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D4102, D4210, D4211. ALTER RANGE joins
/// the compute node to the restored range itself. Held once its database
/// is opened again over the restored range, before it follows the log and
/// is promoted, the node refuses a read and a change alike with SQLSTATE
/// 08T02, as a database being opened again does, and once ALTER RANGE
/// answers it writes the restored range.
///
/// Regression test (R-TEST-7). The join within ALTER RANGE was refused
/// with SQLSTATE 08006 as a change of the service the restore ended, and
/// the node's watch joined later with its database taking statements
/// while it followed the log, so a change meanwhile was refused as by a
/// database that follows another writer's log, which the test of a
/// restore cut short met as it wrote on.
#[test]
fn a_range_opened_again_to_write_takes_no_statement_until_it_writes() {
    let c = Cluster::new("ranges_reopened_to_write", 36);
    let one = c.writer();
    committed(&one.1, true, &[1, 2]);
    one.1.create_restore_point("TWO").unwrap();
    committed(&one.1, false, &[3]);
    std::thread::scope(|scope| {
        let (reached, go) = join_held::hold(36);
        let asked = scope.spawn(|| restore(&one.1, 36, "RESTORE POINT TWO"));
        // ALTER RANGE answering before its join is held joined nothing
        // within the call, so the test tells that at once.
        let mut held_there = false;
        within(JOINING, || {
            held_there = held_there || reached.try_recv().is_ok();
            held_there || asked.is_finished()
        });
        assert!(held_there, "the join is held once opened again: {:?}, {}", c.failed(), asked.is_finished());
        assert_eq!(rows(&one.1.session("APP"), "SELECT K FROM T"), Err(Code::Connection), "a read");
        let change = one.1.session("APP").run("INSERT INTO T VALUES (4)").unwrap_err();
        assert_eq!((change.code, change.sqlstate()), (Code::Connection, SqlState::REOPENING), "a change: {change}");
        go.send(()).unwrap();
        asked.join().unwrap().unwrap();
    });
    committed(&one.1, false, &[4]);
    assert_eq!(held(&one.1), Some(as_held(&[1, 2, 4])), "it writes the restored range");
    one.0.stop();
    drop(one.1.close());
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3750. ALTER RANGE is refused in a
/// transaction with SQLSTATE 25000, to a user neither the owner nor a
/// holder of OPERATOR, of a range the node does not write, and on a
/// database of no cluster with SQLSTATE 0A000.
#[test]
fn a_restore_is_refused_where_it_cannot_run() {
    let c = Cluster::new("ranges_restore_refused", 34);
    let one = c.writer();
    committed(&one.1, true, &[1]);
    let s = one.1.session("APP");
    s.run("INSERT INTO T VALUES (2)").unwrap();
    let within = s.run("ALTER RANGE 34 RESTORE AS OF POSITION 1").unwrap_err();
    assert_eq!(within.code, Code::TransactionState, "{within}");
    s.rollback().unwrap();
    one.1.create_user("CLERK", b"x").unwrap();
    let clerk = one.1.session("CLERK").run("ALTER RANGE 34 RESTORE AS OF POSITION 1").unwrap_err();
    assert_eq!(clerk.code, Code::Privilege, "{clerk}");
    let other = restore(&one.1, 35, "POSITION 1").unwrap_err();
    assert!(other.msg.contains("writes range 34"), "{other}");
    let alone = Database::new();
    alone.create_user("OWNER", b"x").unwrap();
    alone.set_owner("OWNER").unwrap();
    let none = restore(&alone, 1, "POSITION 1").unwrap_err();
    assert_eq!((none.code, none.sqlstate()), (Code::Unsupported, SqlState::FEATURE_NOT_SUPPORTED), "{none}");
    assert_eq!(held(&one.1), Some(as_held(&[1])));
    one.0.stop();
    drop(one.1.close());
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3754. A restore as of a point before a
/// split changed the range's bounds, as a table BOUNDS holds them, is
/// refused with SQLSTATE TBB02, naming the change's position, the range
/// as it was; one as of a point after the split restores it, its bounds
/// as the split left them.
#[test]
fn a_restore_across_a_change_of_bounds_is_refused() {
    let c = Cluster::new("ranges_restore_bounds", 32);
    let one = c.writer();
    one.1
        .schema(
            "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER) CREATE TABLE BOUNDS (ID INTEGER PRIMARY KEY, \
             STATE CHAR(1) NOT NULL, LO VARCHAR(1000) NOT NULL, HI VARCHAR(1000), BELOW BIGINT NOT NULL, ABOVE BIGINT NOT NULL, \
             PEER BIGINT NOT NULL)",
        )
        .unwrap();
    committed(&one.1, false, &[1]);
    let app = one.1.session("APP");
    app.run("INSERT INTO BOUNDS VALUES (32, 'S', '', NULL, 0, 0, 0)").unwrap();
    app.commit().unwrap();
    committed(&one.1, false, &[2]);
    one.1.create_restore_point("BEFORE_SPLIT").unwrap();
    app.run("UPDATE BOUNDS SET HI = 'm', ABOVE = 33").unwrap();
    app.commit().unwrap();
    committed(&one.1, false, &[3]);
    one.1.create_restore_point("AFTER_SPLIT").unwrap();
    committed(&one.1, false, &[4]);
    let refused = restore(&one.1, 32, "RESTORE POINT BEFORE_SPLIT").unwrap_err();
    assert_eq!(refused.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "{refused}");
    assert!(refused.msg.contains("split or a merge") && refused.msg.contains("APP.BOUNDS"), "{refused}");
    assert!(eventually(|| held(&one.1) == Some(as_held(&[1, 2, 3, 4]))), "the range as it was: {:?}", held(&one.1));
    restore(&one.1, 32, "RESTORE POINT AFTER_SPLIT").unwrap();
    assert!(eventually(|| held(&one.1) == Some(as_held(&[1, 2, 3]))), "as of after the split: {}", unread(&one.1));
    let bounds = rows(&one.1.session("APP"), "SELECT HI, ABOVE FROM BOUNDS").unwrap();
    assert_eq!(bounds, ["m,33"], "the bounds the split left");
    one.0.stop();
    drop(one.1.close());
    c.stop();
}

/// Checks the page node of `c` holds `values` in APP.T within the time a
/// writer is given to join, as `what` is committed.
fn reaches(c: &Cluster, values: &[i64], what: &str) {
    let has = || c.pages.database(c.range).is_some_and(|p| held(&p) == Some(as_held(values)));
    assert!(
        within(JOINING, has),
        "{what} reaches the page node: {:?}, {}, {:?}",
        c.pages.database(c.range).map(|p| held(&p)),
        c.told(),
        c.failed()
    );
}

/// Verifies: [EXTENSION] RULES.md D3752. A restore cut short at each step
/// once it was decided, as a crash there leaves it, is finished whole: cut
/// once its intent was put, the range stays whole as it was until the page
/// node starts again and finishes it, shown RESTORING meanwhile (D4101);
/// cut once the mark was appended, once
/// the space was put back and checkpointed, once the log held its records,
/// and once the intent went, the opening done again finishes it. Each time
/// the writer then holds the range restored and writes on, and so does
/// the page node started again.
#[test]
fn a_restore_cut_short_is_finished_whole() {
    let mut c = Cluster::new("ranges_restore_cut", 33);
    let one = c.writer();
    committed(&one.1, true, &[0]);
    let mut expected = vec![0_i64];
    for (n, step) in (1_i64..).zip([Step::Decided, Step::Marked, Step::Finished, Step::Logged, Step::Ended]) {
        committed(&one.1, false, &[n]);
        expected.push(n);
        reaches(&c, &expected, &format!("{step:?}: {n}"));
        one.1.create_restore_point(&format!("P{n}")).unwrap();
        committed(&one.1, false, &[100 + n]);
        reaches(&c, &[expected.as_slice(), &[100 + n]].concat(), &format!("{step:?}: {}", 100 + n));
        restore_cut::at(33, step);
        let began = std::time::Instant::now();
        let done = restore(&one.1, 33, &format!("RESTORE POINT P{n}"));
        let answered = began.elapsed();
        if step == Step::Decided {
            let cut = done.unwrap_err();
            assert!(cut.msg.contains("cut short"), "{step:?}: {cut}");
            let page = c.pages.database(33).unwrap();
            assert_eq!(held(&page), Some(as_held(&[expected.as_slice(), &[100 + n]].concat())), "{step:?}: whole as it was");
            owned(&c.page_db);
            assert_eq!(state_of(&c.page_db, 33), "RESTORING", "{step:?}: its intent stands");
        } else {
            done.unwrap();
        }
        c.restart_pages();
        let joined = within(JOINING, || held(&one.1) == Some(as_held(&expected)));
        let page = c.pages.database(33).map(|p| held(&p));
        let (failure, at) = (c.pages.failure(33), began.elapsed());
        assert!(
            joined,
            "{step:?}: restored, the writer joined it: {:?}, {}, {:?}, the page node {page:?} {failure:?}, {answered:?} {at:?}",
            held(&one.1),
            unread(&one.1),
            c.failed()
        );
        reaches(&c, &expected, &format!("{step:?}: restored"));
    }
    committed(&one.1, false, &[50]);
    expected.push(50);
    assert!(eventually(|| c.pages.database(33).is_some_and(|p| held(&p) == Some(as_held(&expected)))), "it writes on");
    assert!(c.pages.database(33).unwrap().restore_decided().unwrap().is_none(), "no restore is left decided");
    one.0.stop();
    drop(one.1.close());
    c.stop();
}
