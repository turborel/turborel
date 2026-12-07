//! A running database kept by no group made a group in place, and a group
//! shrunk to one (RULES.md D2930, D2933). The database is opened from its
//! files as itself, as a server opens it, and offered a group. ALTER
//! DATABASE REPLICATION MEMBERS makes it the first member, keeping its
//! rows, and the members it names join by recovery, while a writer goes
//! on. A login meanwhile is told to connect again. A member stopped as it
//! joins holds nothing back, and joins once started again. A group of three
//! shrunk to one member goes on taking writes, started again too.

use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use turborel::db::{Database, Grouping, LogStorage, OpenOptions, OpenedLog, Session, StorePlace};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::{Decimal, Value};
use turborel_protocol::{Failure, Reply, Request};
use turborel_replication::ReplicaId;
use turborel_server::replication::{self, Replication};
use turborel_server::settings::{self, REPLICATION_TLS, TICK_MS};
use turborel_test_support::database::rows;
use turborel_test_support::server::Raw;

use crate::common::{Kept, Scratch, state};
use crate::replication::{Node, at_one_epoch, eventually, holds_key, on_primary, ports, primary, release, start};

/// A writer at the databases of a group on a thread of its own, told to
/// stop as it is dropped. It is not joined then, so a test that fails
/// while a commit waits ends, not waiting for it.
struct Writer {
    done: Arc<AtomicBool>,
    told: mpsc::Receiver<Vec<i64>>,
    at: Arc<Mutex<Vec<Database>>>,
}

impl Writer {
    /// Inserts keys from `from` up at `db`, and at each database added,
    /// as `write_until` does.
    fn at(db: &Database, from: i64) -> Writer {
        let (done, (tell, told)) = (Arc::new(AtomicBool::new(false)), mpsc::channel());
        let at = Arc::new(Mutex::new(vec![db.clone()]));
        let (dbs, stop) = (Arc::clone(&at), Arc::clone(&done));
        std::thread::spawn(move || drop(tell.send(write_until(&dbs, from, &stop))));
        Writer { done, told, at }
    }

    /// Writes at `db` too, a member added, once the primary moves there.
    fn also(&self, db: &Database) {
        self.at.lock().unwrap().push(db.clone());
    }

    /// Stops it, and gives the keys whose commits returned.
    fn stopped(self) -> Vec<i64> {
        self.done.store(true, Ordering::SeqCst);
        self.told.recv_timeout(Duration::from_secs(30)).expect("the writer stops")
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
    }
}

/// The node a database made a group in place starts, once it is made.
type Grown = Arc<Mutex<Option<Replication>>>;

/// The keys of T, in order, at `db`, as Y.
fn keys(db: &Database) -> Vec<i64> {
    rows(&db.session("Y"), "SELECT K FROM T ORDER BY K").unwrap_or_default().iter().map(|k| k.parse().unwrap()).collect()
}

/// A database kept by no group, in `scratch`'s `node1`, opened from its
/// files as itself, its node settings in the clear with 50 ms ticks and
/// `set` besides, offered a group whose node is kept in what it gives. It
/// has the owner OWNER, and Y's table T holding 1 and 2.
fn single(scratch: &Scratch, runtime: &tokio::runtime::Runtime, set: &[(&str, &str)]) -> (Database, Kept, Grown) {
    let db = Database::new();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    settings::declare_replication(&db).unwrap();
    db.set_setting(REPLICATION_TLS, &Value::Char("OFF".into())).unwrap();
    db.set_setting(TICK_MS, &Value::Exact(Decimal::new(50, 0))).unwrap();
    for (name, value) in set {
        db.set_setting(name, &Value::Char((*value).into())).unwrap();
    }
    let dir = scratch.path("node1");
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
    let grown: Grown = Arc::default();
    let keeping = Arc::clone(&grown);
    replication::offer_grouping(&db, &dir, runtime.handle(), Arc::new(move |node| *keeping.lock().unwrap() = Some(node))).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    let s = db.session("Y");
    s.run("INSERT INTO T VALUES (1), (2)").unwrap();
    s.commit().unwrap();
    (db, kept, grown)
}

/// Whether `node` has joined its group, as its replica recovered.
fn joined(node: &Node) -> bool {
    node.kept.all().iter().any(|e| e.contains("Recovered {"))
}

/// Runs `sql` as OWNER at `db`, a change of members. It answers done, or,
/// as the replica enters the epoch the change begins or halts before the
/// statement learns the commit, a connection lost whose outcome is unknown
/// (SQLSTATE 08006), after which its client connects again (RULES.md
/// D2938). It never answers a failure. What the change did is tested after.
fn changed(db: &Database, sql: &str) {
    let ran = db.session("OWNER").run(sql);
    assert!(answered(&ran), "{ran:?}");
}

/// Whether `ran`, a change of members asked once, was done or answered
/// as a connection lost, its outcome unknown (SQLSTATE 08006, RULES.md
/// D2938). What the change did is tested after.
fn answered<T>(ran: &Result<T>) -> bool {
    ran.as_ref().is_ok() || ran.as_ref().is_err_and(|e| e.sqlstate() == SqlState::CONNECTION_FAILURE)
}

/// The epoch all of `db`'s REPLICAS shows its members at, once they are
/// at one. A read refused, as one is while the database is opened again in
/// place as the primary moves, shows no epoch, so it is read again and
/// never taken for epoch 0. A read that answers shows the epoch's members,
/// which a member's REPLICAS keeps from its first epoch on, so an answer of
/// none fails.
fn epoch(db: &Database) -> u64 {
    let seen = || rows(&db.session("OWNER"), "SELECT EPOCH FROM INFORMATION_SCHEMA.REPLICAS");
    let (mut found, mut none) = (None, false);
    let at_one = eventually(|| {
        let read = seen();
        none |= read.as_ref().is_ok_and(Vec::is_empty);
        found = read.ok().filter(|r| r.windows(2).all(|w| w[0] == w[1])).and_then(|r| r.first().cloned());
        found.is_some()
    });
    assert!(at_one && !none, "at one {at_one}, an answer of none {none}, now {:?}", seen());
    found.map_or(0, |e| e.parse().unwrap())
}

/// The members `db`'s REPLICAS shows, by number.
fn shown(db: &Database) -> Vec<String> {
    rows(&db.session("OWNER"), "SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER").unwrap_or_default()
}

/// The members at `ports` that `which` numbers, from 1, as REPLICATION
/// MEMBERS names them.
fn members(ports: &[u16], which: &[usize]) -> String {
    which.iter().map(|&n| format!("{n}=localhost:{}", ports[n - 1])).collect::<Vec<_>>().join(",")
}

/// A session of `db` as Y, begun as a server's client logs in, refused
/// while its database is being opened again, so it waits.
fn logged_in(db: &Database) -> Session {
    loop {
        let session = db.session("Y");
        if session.check_service().is_ok() {
            return session;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Inserts keys from `from` up as Y, each committed on its own, until
/// `done`, at the first of the databases `at` holds. A statement refused,
/// as the database is opened again, a member changed or the primary
/// moved, has the writer log in again at the next, as a client connects
/// again, and go on with the next key. Gives the keys whose commits
/// returned.
fn write_until(at: &Mutex<Vec<Database>>, from: i64, done: &AtomicBool) -> Vec<i64> {
    let next = |n: usize| {
        let dbs = at.lock().unwrap();
        dbs[n % dbs.len()].clone()
    };
    let (mut told, mut k, mut n) = (Vec::new(), from, 0_usize);
    let mut session = logged_in(&next(n));
    while !done.load(Ordering::SeqCst) {
        let wrote = session.run(&format!("INSERT INTO T VALUES ({k})")).and_then(|_| session.commit());
        if wrote.is_ok() {
            told.push(k);
        } else {
            std::thread::sleep(Duration::from_millis(10));
            n = n.wrapping_add(1);
            session = logged_in(&next(n));
        }
        k += 1;
    }
    told
}

/// Asks `sql`, a change of members, of whichever of `dbs` serves as
/// primary until one answers it done. Asked again after an outcome
/// unknown, or once done, it is done and changes nothing (RULES.md D2939),
/// and a backup refuses it (SQLCODE -917).
fn asked(dbs: &[&Database], sql: &str) -> bool {
    eventually(|| dbs.iter().any(|db| db.session("OWNER").run(sql).is_ok()))
}

/// The database `db` made a group of two in place, as OWNER, and then of
/// three, while a writer goes on at it, with the members at `ports` but
/// the first started as each is added. Gives the node made, the members
/// started and the keys the writer was told committed, once writes have
/// gone on after each.
fn grown_while_written(
    (scratch, runtime): (&Scratch, &tokio::runtime::Runtime),
    (db, grown): (&Database, &Grown),
    ports: &[u16],
) -> (Replication, Vec<Node>, Vec<i64>) {
    let writer = Writer::at(db, 100);
    let owner = db.session("OWNER");
    release(ports[0]);
    let ran = owner.run(&format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(ports, &[1, 2])));
    assert!(answered(&ran), "{ran:?}");
    // The statement ended its session's service, as its database was
    // opened again in place, so its client connects again.
    assert_eq!(rows(&owner, "SELECT K FROM Y.T").err(), Some(Code::Connection));
    let mut nodes = vec![start(scratch, (2, &ports[..2]), None, runtime, false)];
    writer.also(&nodes[0].db);
    assert!(eventually(|| joined(&nodes[0])), "member 2 joins: {:?}", nodes[0].kept.all());
    assert!(eventually(|| keys(db).len() > 10), "writes go on once member 2 joins: {:?}", nodes[0].kept.all());
    let third = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(ports, &[1, 2, 3]));
    assert!(asked(&[db, &nodes[0].db], &third), "member 3 is added");
    assert!(eventually(|| shown(db) == ["1", "2", "3"]), "member 3 is added: {:?}", shown(db));
    let entered = epoch(db);
    // Asked again once done, as after an outcome unknown, it is done and
    // begins no epoch (RULES.md D2939).
    assert!(asked(&[db, &nodes[0].db], &third), "the change asked again once done");
    nodes.push(start(scratch, (3, ports), None, runtime, false));
    writer.also(&nodes[1].db);
    assert!(eventually(|| joined(&nodes[1])), "member 3 joins: {:?}", nodes[1].kept.all());
    let before = keys(db).len();
    assert!(eventually(|| keys(db).len() > before + 10), "writes go on once member 3 joins: {:?}", nodes[1].kept.all());
    assert_eq!(epoch(db), entered, "the change asked again began no epoch");
    let told = writer.stopped();
    let node = grown.lock().unwrap().take().expect("the node made in place");
    (node, nodes, told)
}

/// Why the first does not hold every key the writer was told committed,
/// for the failure. It names the keys missing and says which of three it
/// is. The first's read was refused; it holds a key past one missing, so
/// rows are missing; or it lacks only the newest, so it lags. For the
/// first and each of `others` it tells how many of the missing it holds,
/// its last key, and the failure of its replay thread, which then follows
/// no more. The events of each follow.
fn told_missing(first: &Node, others: &[Node], told: &[i64]) -> String {
    let read = rows(&first.db.session("Y"), "SELECT K FROM T ORDER BY K");
    let held = keys(&first.db);
    let missing: Vec<i64> = told.iter().copied().filter(|k| !held.contains(k)).collect();
    let past = missing.first().is_some_and(|m| held.iter().any(|h| h > m));
    let kind = match (&read, past) {
        (Err(code), _) => format!("the first's read was refused ({code:?})"),
        (Ok(_), true) => "the first holds a key past one missing, so rows are missing".to_owned(),
        (Ok(_), false) => "the first lacks only the newest keys, so it lags".to_owned(),
    };
    let events = |n: &Node| {
        let all = n.kept.all();
        all.into_iter().filter(|e| !e.starts_with("Registered") && !e.starts_with("SettingChanged")).collect::<Vec<_>>()
    };
    let told_of = |n: &Node| {
        let (has, failed) = (keys(&n.db), events(n).into_iter().filter(|e| e.contains("replica-apply") && e.contains("Failed")));
        let replay = failed.collect::<Vec<_>>();
        let replay = if replay.is_empty() { "its replay thread runs".to_owned() } else { format!("its replay thread FAILED {replay:?}") };
        format!("holds {} of the missing, last {:?}, {replay}", missing.iter().filter(|k| has.contains(k)).count(), has.last())
    };
    let mut said = vec![format!("{kind}: missing {missing:?} of {} told", told.len()), format!("first {}", told_of(first))];
    said.extend(others.iter().enumerate().map(|(n, other)| format!("member {} {}", n + 2, told_of(other))));
    said.push(format!("FIRST EVENTS {:?}", events(first)));
    said.extend(others.iter().enumerate().map(|(n, other)| format!("MEMBER {} EVENTS {:?}", n + 2, events(other))));
    said.join("\n")
}

/// Verifies: [EXTENSION] RULES.md D2930, D2931, D2933 [VRR §7]. A
/// database kept by no group, holding rows, is made a group of two by
/// ALTER DATABASE REPLICATION MEMBERS while a writer goes on, and then of
/// three. The first statement returns, its session's service ended
/// (SQLCODE -919). Each member added, started over an empty directory,
/// joins by recovery, and writes go on. Every row
/// held before and every key the writer was told committed, through the
/// change, is held by all three, and the first serves as primary.
/// REPLICAS shows the three at one epoch of 1 or more. A row committed
/// after reaches every member.
#[test]
fn a_single_database_grows_to_three_while_written() {
    let scratch = Scratch::new("grouped-grow");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let (db, kept, grown) = single(&scratch, &runtime, &[]);
    let (node, mut nodes, told) = grown_while_written((&scratch, &runtime), (&db, &grown), &ports);
    let first = Node { db, replica: node, kept };
    // The first may be a backup now, the primary moved, so it comes to
    // hold what the writer was told committed.
    let holds_told = || {
        let held = keys(&first.db);
        held.starts_with(&[1, 2]) && told.iter().all(|k| held.contains(k))
    };
    assert!(eventually(holds_told), "{}", told_missing(&first, &nodes, &told));
    let held = keys(&first.db);
    for member in &nodes {
        assert!(eventually(|| keys(&member.db).len() >= held.len()), "{:?}", member.kept.all());
        assert!(told.iter().all(|k| keys(&member.db).contains(k)));
    }
    let shown = "SELECT MEMBER, EPOCH FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    let seen = || rows(&first.db.session("OWNER"), shown);
    assert!(eventually(|| seen().is_ok_and(|r| at_one_epoch(&r, &["1", "2", "3"], 1))), "{:?}", seen());
    nodes.insert(0, first);
    on_primary(&nodes, |db| {
        let s = db.session("Y");
        if holds_key(&s, "T", 99_999)? {
            return Ok(());
        }
        s.run("INSERT INTO T VALUES (99999)").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    for member in &nodes {
        assert!(eventually(|| keys(&member.db).contains(&99_999)), "{:?}", member.kept.all());
    }
    for member in nodes {
        member.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D2930, D2933, D2935, D2936 [VRR §4.3,
/// §7]. A database made a group of two, its second member joined, and then
/// of three, its third member stopped as it joins, goes on committing with
/// the two. The third, started again over what it left, joins and holds
/// every row. Each member then stops within a minute, its export let go.
#[test]
fn a_member_failing_as_it_joins_holds_nothing_back() {
    let scratch = Scratch::new("grouped-failing");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let (db, kept, grown) = single(&scratch, &runtime, &[]);
    release(ports[0]);
    changed(&db, &format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&ports, &[1, 2])));
    let first = Node { db, replica: grown.lock().unwrap().take().unwrap(), kept };
    let mut nodes = vec![first, start(&scratch, (2, &ports[..2]), None, &runtime, false)];
    assert!(eventually(|| joined(&nodes[1])), "member 2 joins: {:?} {:?}", nodes[1].kept.all(), nodes[0].kept.all());
    let insert = |k: i64| {
        move |db: &Database| {
            let s = db.session("Y");
            if holds_key(&s, "T", k)? {
                return Ok(());
            }
            s.run(&format!("INSERT INTO T VALUES ({k})")).map_err(|e| e.code)?;
            s.commit().map_err(|e| e.code)
        }
    };
    on_primary(&nodes, insert(3));
    let third = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&ports, &[1, 2, 3]));
    on_primary(&nodes, |db| {
        let ran = db.session("OWNER").run(&third);
        if answered(&ran) { Ok(()) } else { ran.map(drop).map_err(|e| e.code) }
    });
    let Node { db: failing, replica, kept: _ } = start(&scratch, (3, &ports), None, &runtime, false);
    replica.stop(&failing).unwrap();
    // A member stopped as it joins may hold no state to close cleanly on.
    // Its failure is what is tested, and its handle is let go as a crash
    // lets it go.
    let _ = failing.close();
    drop(failing);
    for k in 10..20 {
        on_primary(&nodes, insert(k));
    }
    let again = start(&scratch, (3, &ports), None, &runtime, false);
    let all: Vec<i64> = [1, 2, 3].into_iter().chain(10..20).collect();
    assert!(eventually(|| keys(&again.db) == all), "{:?} {:?}", keys(&again.db), again.kept.all());
    nodes.push(again);
    stopped_in_time(nodes);
}

/// Stops each of `nodes` on a thread of its own, failing if they have not
/// all stopped within a minute, so a database's close that waits for good
/// fails the test and does not hang it (RULES.md D2936).
fn stopped_in_time(nodes: Vec<Node>) {
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        nodes.into_iter().for_each(Node::stop);
        // The test may have failed and gone, no one left to tell.
        let _gone = tell.send(());
    });
    assert!(told.recv_timeout(Duration::from_secs(60)).is_ok(), "a node did not stop in time, its database's close waiting");
}

/// Verifies: [EXTENSION] RULES.md D57, D2934 [VRR §7]. A group of three is
/// shrunk to its primary alone by ALTER DATABASE REPLICATION MEMBERS while
/// a writer goes on there. The two left are told `removed`. The one kept
/// is opened again in place once, as it enters the epoch, and serves alone,
/// REPLICAS showing it alone. It holds every key the writer was told
/// committed, and goes on taking writes. Started again over its
/// directory, its settings naming the three, it serves alone from its log
/// and takes writes still.
#[test]
fn a_group_of_three_shrinks_to_one_that_takes_writes() {
    let scratch = Scratch::new("grouped-shrink");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    let serving = primary(&nodes, "X");
    serving.db.create_user("OWNER", b"x").unwrap();
    serving.db.set_owner("OWNER").unwrap();
    serving.db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    let kept = serving.replica.transport().me().0;
    let writer = Writer::at(&serving.db, 1);
    assert!(eventually(|| keys(&serving.db).len() > 3));
    let service = serving.db.login_service().unwrap();
    let alone = members(&ports, &[usize::try_from(kept).unwrap()]);
    changed(&serving.db, &format!("ALTER DATABASE REPLICATION MEMBERS '{alone}'"));
    // The primary kept is deposed as it enters the epoch the change begins,
    // as any reconfiguration's primary is, and opened again in place once,
    // or by a view change before. A writer's transaction refused meanwhile
    // does not halt it (RULES.md D2934, D2941). A login meanwhile is told to
    // connect again (SQLSTATE 08T02).
    let once = eventually(|| serving.db.login_service().ok() == Some(service + 1));
    assert!(once, "the service was {service}, now {:?}: {:?}", serving.db.login_service(), serving.kept.all());
    let before = keys(&serving.db).len();
    assert!(eventually(|| keys(&serving.db).len() > before + 3), "writes go on alone: {:?}", serving.kept.all());
    let told = writer.stopped();
    for left in nodes.iter().filter(|n| n.replica.transport().me().0 != kept) {
        assert!(eventually(|| left.kept.all().iter().any(|e| e.contains("Removed"))), "{:?}", left.kept.all());
    }
    let held = keys(&serving.db);
    assert!(told.iter().all(|k| held.contains(k)), "told {told:?}, held {held:?}");
    assert_eq!(serving.db.login_service().ok(), Some(service + 1), "opened again once: {:?}", serving.kept.all());
    let shown = "SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS";
    assert!(eventually(|| rows(&serving.db.session("OWNER"), shown) == Ok(vec![kept.to_string()])));
    let mut nodes = nodes;
    let at = nodes.iter().position(|n| n.replica.transport().me() == ReplicaId(kept)).unwrap();
    nodes.remove(at).stop();
    for left in nodes {
        left.stop();
    }
    let again = start(&scratch, (kept, &ports), None, &runtime, false);
    assert!(eventually(|| again.serves()), "{:?}", again.kept.all());
    let s = again.db.session("Y");
    s.run("INSERT INTO T VALUES (99999)").unwrap();
    s.commit().unwrap();
    assert!(keys(&again.db).contains(&99_999) && told.iter().all(|k| keys(&again.db).contains(k)));
    again.stop();
}

/// A log storage that a regroup failing before it opens a log never opens.
struct Unopened;

impl LogStorage for Unopened {
    fn name(&self) -> &'static str {
        "unopened"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        Ok(None)
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(Arc::new(MemoryLog::new()))
    }
}

/// A grouping a test sets in place of a server's. It asks
/// `Database::regroup`, and while the database is being opened again a
/// client logs in to the server at `address`, trusted, as OWNER, each
/// refusal kept in `told`. The change of the directory then fails, so the
/// database is opened again as it was.
struct Probing {
    address: SocketAddr,
    told: Arc<Mutex<Vec<Failure>>>,
}

impl Grouping for Probing {
    fn name(&self) -> &'static str {
        "probing"
    }
    fn group(&self, db: &Database, _members: &[(u32, String)]) -> Result<()> {
        let regrouping = |_: &StorePlace<'_>, _: Lsn| {
            let refused = Raw(TcpStream::connect(self.address).unwrap()).hello_refused("OWNER");
            self.told.lock().unwrap().push(refused);
            Err(SqlError::new(Code::Api, "the test changes no directory"))
        };
        db.regroup(Box::new(Unopened), &regrouping).map(drop)
    }
}

/// Verifies: [EXTENSION] RULES.md D2918, D2931. A login to a server while
/// ALTER DATABASE REPLICATION MEMBERS makes its database, kept by no
/// group, a group of one in place is refused with SQLSTATE 08T02 and
/// SQLCODE -919, as the database is being opened again, never with 08004,
/// so its client connects again on its own. A connection logged in before
/// fails its next request as lost (08006). The change of the directory
/// failing, the statement fails, and the database serves again as it was,
/// taking a login and a write.
#[test]
fn a_login_while_a_database_is_made_a_group_is_told_to_connect_again() {
    let scratch = Scratch::new("grouped-login");
    let db = Database::new();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, &scratch.path("node1"), &OpenOptions::default()).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let server = crate::common::start(&db, &[]);
    let told = Arc::new(Mutex::new(Vec::new()));
    db.set_grouping(Box::new(Probing { address: server.address, told: Arc::clone(&told) })).unwrap();
    let mut before = server.raw();
    before.hello("OWNER");
    let ran = db.session("OWNER").run("ALTER DATABASE REPLICATION MEMBERS '1=localhost:1,2=localhost:2'");
    assert!(ran.is_err(), "the change of the directory failed");
    let refusals: Vec<(String, i32)> = told.lock().unwrap().iter().map(|f| (state(f).0.to_owned(), state(f).1)).collect();
    assert_eq!(refusals, [("08T02".to_owned(), -919)], "{:?}", told.lock().unwrap());
    before.send(&Request::Query { sql: "VALUES 1".into(), ends: true, attributes: vec![], multi: false });
    let Some(Reply::Error(lost)) = before.receive() else { panic!("a session of the service before goes on") };
    assert_eq!(state(&lost).0, "08006", "{}", lost.message);
    server.raw().hello("OWNER");
    db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    let s = db.session("Y");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    assert_eq!(keys(&db), [1]);
    server.stop();
}

/// Verifies: [EXTENSION] RULES.md D2930, D2933, D2935. A database kept by
/// no group whose node's settings leave its links' TLS unnamed is refused
/// the statement (SQLCODE -910), and so is one naming three members, as
/// two added at once could not join. Nothing of it changes. Its sessions go on,
/// it takes writes, and its directory's member file records it still a
/// database kept alone (RULES.md D3670). A database no
/// server offered a group is refused it as kept by no group (-910), and a
/// list malformed is refused for its form (-103).
#[test]
fn a_database_that_cannot_be_grouped_is_left_as_it_was() {
    let scratch = Scratch::new("grouped-refused");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let (db, _, grown) = single(&scratch, &runtime, &[(REPLICATION_TLS, "ON")]);
    let owner = db.session("OWNER");
    release(ports[0]);
    let alter = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&ports, &[1, 2]));
    assert_eq!(owner.run(&alter).err().map(|e| e.code), Some(Code::Api));
    let three = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&ports, &[1, 2, 3]));
    assert_eq!(owner.run(&three).err().map(|e| e.code), Some(Code::Api), "two members added at once could not join");
    assert!(grown.lock().unwrap().is_none());
    let member_file = scratch.path("node1").join(turborel_replication::grouped::MEMBER_FILE);
    assert_eq!(std::fs::read_to_string(member_file).unwrap(), "standalone\n", "still a database kept alone (RULES.md D3670)");
    let s = db.session("Y");
    s.run("INSERT INTO T VALUES (3)").unwrap();
    s.commit().unwrap();
    assert_eq!(keys(&db), [1, 2, 3]);
    assert_eq!(owner.run("ALTER DATABASE REPLICATION MEMBERS '1=localhost'").err().map(|e| e.code), Some(Code::SyntaxRule));
    db.close().unwrap();

    let alone = Database::new();
    alone.create_user("OWNER", b"x").unwrap();
    alone.set_owner("OWNER").unwrap();
    assert_eq!(alone.session("OWNER").run(&alter).err().map(|e| e.code), Some(Code::Api));
}
