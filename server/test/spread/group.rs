//! A replica group whose links all pass through relays the test controls,
//! so a member can be cut off from the others and joined again, stopped
//! and started again from its files. Each member reaches each other
//! through a relay of its own, a TCP forwarder between the two ports,
//! which TLS passes through untouched. A member is cut off by closing
//! every relay to and from it, each connection through it ended and each
//! new one closed as it is taken, until it is joined again. A member is
//! silenced by holding what it sends over each connection open through a
//! relay, every one kept open, as a half open connection is, while new
//! ones pass.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::{Code, SqlError};
use turborel::value::{Decimal, Value};
use turborel_replication::Lsn;
use turborel_server::replication::{self, Replication};
use turborel_server::settings::{self, MEMBERS, REPLICA, REPLICATION_CA, TICK_MS};

use turborel_test_support::database::rows;

use crate::common::{Kept, Pki, Scratch, secured};
use crate::replication::{eventually, moving, ports};

/// The tries `Group::on_primary` gives its work, each cut short by a view
/// change at most.
const TRIES: usize = 8;

/// How often a relay's threads look whether it was closed.
const LOOK: Duration = Duration::from_millis(20);

/// A relay from a port to another, which may be closed and opened again.
struct Relay {
    closed: Arc<AtomicBool>,
    /// Of each connection through it, whether what goes each way is held,
    /// from the member reaching through it first and from the one reached
    /// second.
    held: Held,
    /// The connections through it, each its two ends.
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Relay {
    /// A relay listening at `from`, held by `listener`, forwarding to `to`.
    fn start(listener: TcpListener, to: u16) -> Relay {
        let (closed, open) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let held = Held::default();
        let (closed_for, open_for, held_for) = (Arc::clone(&closed), Arc::clone(&open), Arc::clone(&held));
        std::thread::spawn(move || {
            for taken in listener.incoming() {
                let Ok(near) = taken else { continue };
                if closed_for.load(Ordering::SeqCst) {
                    drop(near.shutdown(Shutdown::Both));
                    continue;
                }
                let Ok(far) = TcpStream::connect(("localhost", to)) else { continue };
                relayed(&near, &far, (&open_for, &closed_for), &held_for);
            }
        });
        Relay { closed, held, open }
    }

    /// Ends every connection through it, and closes each new one, or
    /// takes them again.
    fn cut(&self, cut: bool) {
        self.closed.store(cut, Ordering::SeqCst);
        if cut {
            for stream in self.open.lock().unwrap().drain(..) {
                drop(stream.shutdown(Shutdown::Both));
            }
        }
    }
}

/// Whether what goes each way over each connection through a relay is held.
type Held = Arc<Mutex<Vec<[Arc<AtomicBool>; 2]>>>;

/// Pumps `near` and `far` into each other, the two kept in `open` so a
/// cut ends them, each pump ending as `closed` is set, and each way held
/// as `held` comes to say.
fn relayed(near: &TcpStream, far: &TcpStream, (open, closed): (&Mutex<Vec<TcpStream>>, &Arc<AtomicBool>), held: &Held) {
    if let [Ok(a), Ok(b)] = [near.try_clone(), far.try_clone()] {
        open.lock().unwrap().extend([a, b]);
    }
    let ways = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    held.lock().unwrap().push(ways.clone());
    let ways = [(near.try_clone(), far.try_clone(), &ways[0]), (far.try_clone(), near.try_clone(), &ways[1])];
    for (from, into, held) in ways {
        if let (Ok(from), Ok(into)) = (from, into) {
            let (closed, held) = (Arc::clone(closed), Arc::clone(held));
            std::thread::spawn(move || pump(from, into, (&closed, &held)));
        }
    }
}

/// Copies what `from` gives to `into` until either ends or the relay is
/// closed. A read cut short, as one is when its process is stopped and
/// continued, is made again. While `held` is set it reads nothing, so
/// nothing passes and both stay open.
fn pump(mut from: TcpStream, mut into: TcpStream, (closed, held): (&AtomicBool, &AtomicBool)) {
    drop(from.set_read_timeout(Some(LOOK)));
    let mut buffer = [0_u8; 16 * 1024];
    while !closed.load(Ordering::SeqCst) {
        if held.load(Ordering::SeqCst) {
            std::thread::sleep(LOOK);
            continue;
        }
        match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if into.write_all(&buffer[..n]).is_err() {
                    break;
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(_) => break,
        }
    }
    drop(from.shutdown(Shutdown::Both));
    drop(into.shutdown(Shutdown::Both));
}

/// A member, started, or stopped with its files kept.
pub(crate) struct Node {
    pub(crate) db: Database,
    replica: Option<Replication>,
    pub(crate) kept: Kept,
}

impl Node {
    /// Whether it serves as primary now.
    pub(crate) fn serves(&self) -> bool {
        self.replica.as_ref().is_some_and(|r| r.driver().serving().is_some())
    }

    /// Whether it runs.
    pub(crate) fn runs(&self) -> bool {
        self.replica.is_some()
    }

    /// The view it serves as primary of, if it does.
    pub(crate) fn serving(&self) -> Option<u64> {
        self.replica.as_ref().and_then(|r| r.driver().serving())
    }

    /// Through where its database holds the log, and through where the
    /// log is known committed and durable here, which move as it applies
    /// and takes records, if it runs (RULES.md D4286).
    fn positions(&self) -> Option<[Lsn; 3]> {
        self.replica.as_ref().map(|r| {
            let driver = r.driver();
            let (applied, lasting) = driver.positions();
            [driver.holds(), applied, lasting]
        })
    }

    /// Where its replica stands, in words, for a failure's message.
    fn standing(&self) -> String {
        self.replica.as_ref().map_or_else(|| "stopped".to_owned(), |r| format!("holds {:?}, {}", r.driver().holds(), r.driver().describe()))
    }
}

/// A group of members linked through relays, its databases in a scratch
/// directory, secured by mutual TLS.
pub(crate) struct Group {
    scratch: Scratch,
    pki: Pki,
    pub(crate) runtime: tokio::runtime::Runtime,
    /// Each member's own port.
    own: Vec<u16>,
    /// The relays, by the member reaching through it and the one reached.
    relays: Vec<(usize, usize, Relay)>,
    /// The member list each member is given, its own at its port and each
    /// other at the relay it reaches it through.
    lists: Vec<String>,
    /// The file system each member's files are on.
    disks: Vec<Arc<dyn FileSystem>>,
    pub(crate) nodes: Vec<Node>,
    /// How long every try of work on a primary took together, which a
    /// member chosen primary later may take to apply (RULES.md D3081).
    wrote: Mutex<Duration>,
}

impl Group {
    /// A new group of `count` members named for `name`, each started.
    pub(crate) fn new(name: &str, count: usize) -> Group {
        Group::on_disks(name, (0..count).map(|_| Arc::new(OsFileSystem) as Arc<dyn FileSystem>).collect())
    }

    /// A new group named for `name`, a member on each of `disks`, each
    /// started.
    pub(crate) fn on_disks(name: &str, disks: Vec<Arc<dyn FileSystem>>) -> Group {
        let count = disks.len();
        let scratch = Scratch::new(name);
        let pki = crate::common::pki(&format!("{name}-pki"));
        let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
        let own = ports(count);
        let mut relays = Vec::new();
        let mut lists = Vec::new();
        for me in 0..count {
            let mut list = Vec::new();
            for other in 0..count {
                if other == me {
                    list.push(format!("{}=localhost:{}", me + 1, own[me]));
                    continue;
                }
                let relay = ports(1)[0];
                let listener = taken(relay);
                list.push(format!("{}=localhost:{relay}", other + 1));
                relays.push((me, other, Relay::start(listener, own[other])));
            }
            lists.push(list.join(","));
        }
        let mut group = Group { scratch, pki, runtime, own, relays, lists, disks, nodes: Vec::new(), wrote: Mutex::default() };
        for me in 0..count {
            let node = group.started(me, (true, &[]));
            group.nodes.push(node);
        }
        group
    }

    /// Member `me`, started, told the group is new if `new_group`, with
    /// each of `set` set before it follows the group.
    fn started(&self, me: usize, (new_group, set): (bool, &[(&str, Value)])) -> Node {
        let db = Database::new();
        let kept = Kept::default();
        db.set_diagnostics(Box::new(kept.clone())).unwrap();
        settings::declare_replication(&db).unwrap();
        secured(&db, &self.pki, "OFF");
        let text = |s: &str| Value::Char(s.into());
        let number = |n: usize| Value::Exact(Decimal::new(i128::try_from(n).unwrap(), 0));
        db.set_setting(REPLICATION_CA, &text(&self.pki.authority.display().to_string())).unwrap();
        db.set_setting(REPLICA, &number(me + 1)).unwrap();
        db.set_setting(MEMBERS, &text(&self.lists[me])).unwrap();
        db.set_setting(TICK_MS, &number(50)).unwrap();
        for (name, value) in set {
            db.set_setting(name, value).unwrap();
        }
        let dir = self.scratch.path(&format!("node{}", me + 1));
        let prepared = replication::prepare(&db, &dir, new_group).unwrap().unwrap();
        let fs = Arc::clone(&self.disks[me]);
        let holds = db.open_following(&fs, &dir, &OpenOptions::default()).unwrap();
        crate::replication::release(self.own[me]);
        let replica = prepared.start(&db, self.runtime.handle(), holds).unwrap();
        Node { db, replica: Some(replica), kept }
    }

    /// Cuts member `me` off from every other, or joins it again.
    pub(crate) fn cut(&self, me: usize, cut: bool) {
        for (from, to, relay) in &self.relays {
            if *from == me || *to == me {
                relay.cut(cut);
            }
        }
    }

    /// Cuts the link between members `a` and `b`, both ways, or joins it
    /// again (RULES.md D4182).
    pub(crate) fn link(&self, (a, b): (usize, usize), cut: bool) {
        for (from, to, relay) in &self.relays {
            if (*from, *to) == (a, b) || (*from, *to) == (b, a) {
                relay.cut(cut);
            }
        }
    }

    /// Holds what member `me` sends over every connection open to another
    /// now, each kept open, as a half open connection is, while new ones
    /// pass. Not `silent`, it lets every connection held go again.
    pub(crate) fn silence(&self, me: usize, silent: bool) {
        for (from, to, relay) in &self.relays {
            let way = match (*from == me, *to == me) {
                (true, _) => 0,
                (_, true) => 1,
                _ => continue,
            };
            let mut held = relay.held.lock().unwrap();
            for ways in held.iter() {
                ways[way].store(silent, Ordering::SeqCst);
            }
            if !silent {
                held.clear();
            }
        }
    }

    /// Stops member `me`, its files kept. A database closes with no
    /// transaction open, so one a writer's session holds as it stops is let
    /// end first.
    pub(crate) fn stop(&mut self, me: usize) {
        let node = &mut self.nodes[me];
        if let Some(replica) = node.replica.take() {
            replica.stop(&node.db).unwrap();
            let mut refused = None;
            let closed = eventually(|| {
                refused = node.db.close().err();
                refused.is_none()
            });
            assert!(closed, "member {me} closes: {refused:?}");
        }
    }

    /// Starts member `me` again from its files.
    pub(crate) fn restart(&mut self, me: usize) {
        self.restart_with(me, &[]);
    }

    /// Starts member `me` again from its files, with each of `set` set
    /// before it follows the group, as a member's own settings are.
    pub(crate) fn restart_with(&mut self, me: usize, set: &[(&str, Value)]) {
        if self.nodes[me].runs() {
            return;
        }
        self.nodes[me] = self.started(me, (false, set));
    }

    /// Whether `done` comes true within the time a member may take to
    /// apply what the work on a primary wrote, `PATIENCE` past the time
    /// every try of it took (RULES.md D3081). That bound is begun again
    /// each time a member's log positions move, as a member applying
    /// records is no member stuck (RULES.md D4286).
    pub(crate) fn applied(&self, done: impl FnMut() -> bool) -> bool {
        let progress = || self.nodes.iter().map(Node::positions).collect::<Vec<_>>();
        moving(*self.wrote.lock().unwrap(), progress, done)
    }

    /// The place of the member serving as primary, once one serves. A
    /// member chosen in a view change serves once its database holds the
    /// whole log it took over, so it may first apply every record the work
    /// on a primary wrote, as an index built on one thread. A slow host
    /// takes about as long to apply them as to write them, so the wait is
    /// `PATIENCE` past the time every try of that work took (RULES.md
    /// D3081), begun again while the members' log positions move (RULES.md
    /// D4286).
    pub(crate) fn primary(&self) -> usize {
        let mut found = None;
        let wrote = *self.wrote.lock().unwrap();
        let began: Vec<String> = self.nodes.iter().map(Node::standing).collect();
        assert!(
            self.applied(|| {
                found = self.nodes.iter().position(Node::serves);
                found.is_some()
            }),
            "no member serves within {wrote:?} past the patience while the log positions stood, standing {began:?} as the wait began and {:?} at its end: {:?}",
            self.nodes.iter().map(Node::standing).collect::<Vec<_>>(),
            self.nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
        );
        found.unwrap()
    }

    /// Does `work` on the member serving as primary until it is done, on
    /// the one serving next if a view change deposed it meanwhile. Each try
    /// waits up to `PATIENCE` for a member to serve, so a setup of many
    /// seconds that a view change cuts short is tried again whole, up to
    /// `TRIES` times, and not cut off by one wait over all its tries. A
    /// commit a view change left in doubt (SQLSTATE 08007) is tried again
    /// too, as each setup begins by undoing what an earlier try left.
    ///
    /// A refusal tells all it holds, so work that keeps the error whole
    /// names the statement refused.
    pub(crate) fn on_primary<E: Refused>(&self, work: impl Fn(&Database) -> Result<(), E>) {
        let (began, mut tries) = (std::time::Instant::now(), Vec::new());
        for _ in 0..TRIES {
            let at = self.primary();
            let this_try = std::time::Instant::now();
            let outcome = work(&self.nodes[at].db);
            let mut wrote = self.wrote.lock().unwrap();
            *wrote = wrote.saturating_add(this_try.elapsed());
            drop(wrote);
            tries.push(format!("{outcome:?} on member {at} at {} ms", began.elapsed().as_millis()));
            match outcome.map_err(|e| e.code()) {
                Ok(()) => return,
                Err(Code::TransactionState | Code::Conflict | Code::Connection | Code::InDoubt) => {}
                Err(e) => panic!("{e:?} after {tries:?}"),
            }
        }
        let changes: Vec<Vec<String>> = self.nodes.iter().map(|n| n.kept.of("Replica")).collect();
        panic!("the work is not done on a primary: tries {tries:?}, changes {changes:?}");
    }

    /// Drops schema Y on `db` when an earlier try of a setup left it, in
    /// part or whole, so that a setup `on_primary` runs again after a view
    /// change starts over and does not meet its own tables.
    pub(crate) fn begun(db: &Database) -> Result<(), Code> {
        let s = db.session("Y");
        if rows(&s, "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'Y'")?.is_empty() {
            return Ok(());
        }
        s.run("DROP SCHEMA Y CASCADE").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    }

    /// Makes user `name` on `db`, unless an earlier try of a setup made it.
    pub(crate) fn user(db: &Database, name: &str) -> Result<(), Code> {
        match db.create_user(name, b"x") {
            Ok(()) | Err(SqlError { code: Code::Constraint | Code::Policy, .. }) => Ok(()),
            Err(e) => Err(e.code),
        }
    }

    /// Stops every member.
    pub(crate) fn stop_all(mut self) {
        for me in 0..self.nodes.len() {
            self.stop(me);
        }
    }
}

/// What work `Group::on_primary` does may fail with, a code alone or an
/// error whole, its message naming the statement refused.
pub(crate) trait Refused: std::fmt::Debug {
    /// The code of the refusal.
    fn code(&self) -> Code;
}

impl Refused for Code {
    fn code(&self) -> Code {
        *self
    }
}

impl Refused for SqlError {
    fn code(&self) -> Code {
        self.code
    }
}

/// The listener at `port`, which `ports` gave and holds, let go of and
/// taken again by the test.
fn taken(port: u16) -> TcpListener {
    crate::replication::release(port);
    let mut listener = None;
    assert!(eventually(|| {
        listener = TcpListener::bind(("127.0.0.1", port)).ok();
        listener.is_some()
    }));
    listener.unwrap()
}
