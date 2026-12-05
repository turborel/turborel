//! A primary whose database stopped taking changes as a hand-over it was
//! asked failed, started again in place so that its group has a writer
//! again, or, on a node of host plug-ins, its node stopped (RULES.md
//! D1618, D1258, D1429, D270). One whose database stopped so as a change
//! of members waits is not halted, as the epoch the change begins opens
//! the database again (D2941). The group of three runs in one process,
//! its frames carried between inboxes, some of them dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn};
use turborel::threads::{JobAsker, JobPolicy};
use turborel::value::Value;
use turborel_replication::driver::{Blocking, Inbox, Remake, Ticks, Unwatched};
use turborel_replication::plugin::plugged;
use turborel_replication::{
    Consensus, Driver, DriverJob, GroupLogs, Journal, LogJournal, Member as Named, Parts, Recovered, ReplicaId, Transport, Vr, VrOptions,
    WholeFiles,
};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::logs::Watched;
use turborel_test_support::replication::configuration;

use crate::common::{ids, nonce};
use crate::processes::program;

/// The interval of a tick, long enough that a backup of a group on a
/// loaded machine still hears its primary.
const TICK: Duration = Duration::from_millis(50_u64);

/// The longest a test waits for the group to come to what it looks for.
const PATIENCE: Duration = Duration::from_secs(60_u64);

/// The longest the group may go with no writer once the hand-over failed.
/// It is derived, not swept. The backups give the halted primary up after
/// a view timeout of 2 s, and a view change and the restart take a few
/// ticks more. Ten view timeouts leave room for a loaded runner, and are
/// a third of `PATIENCE`, which a primary never started again reaches.
const WRITERLESS: Duration = Duration::from_secs(20_u64);

/// The options of the group. A view timeout of 40 ticks, 2 s, and a lease
/// of half that, 1 s, so a hand-over asked just after a backup's frames
/// stop is still taken, and it fails a view timeout later.
fn options() -> VrOptions {
    VrOptions { heartbeat_ticks: 2, view_timeout_ticks: 40, resend_records: 8, lease_ticks: 20 }
}

/// A member's inbox, and what asks for its driver's job.
type Link = (Arc<Inbox>, JobAsker);

/// The links of a group's members, by replica, once all are made.
type Links = Arc<OnceLock<BTreeMap<ReplicaId, Link>>>;

/// The frames dropped, by sender and receiver.
type Muted = Arc<Mutex<BTreeSet<(ReplicaId, ReplicaId)>>>;

/// A transport within the process, of the member `0`. A frame goes into
/// its receiver's inbox and asks for its driver's job, unless it is muted.
struct Within(ReplicaId, Links, Muted);

impl Transport for Within {
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        if self.2.lock().unwrap_or_else(PoisonError::into_inner).contains(&(self.0, to)) {
            return Ok(());
        }
        let link = self.1.get().and_then(|all| all.get(&to));
        let (inbox, asker) = link.ok_or_else(|| SqlError::new(Code::Api, format!("[TOOL] replica {} is no member", to.0)))?;
        inbox.push(self.0, frame.to_vec());
        asker.ask();
        Ok(())
    }
    fn members(&self) -> Vec<ReplicaId> {
        ids(3_u32)
    }
}

/// A member: its driver over a journal kept in memory, and its database.
struct Member {
    id: ReplicaId,
    driver: Arc<Driver>,
    db: Database,
    link: Link,
}

impl Member {
    /// T's keys on its database, if it shows them.
    fn shown(&self) -> Option<Vec<String>> {
        rows(&self.db.session("APP"), "SELECT K FROM T ORDER BY K").ok()
    }
}

/// What makes member `me`'s consensus and journal again from `journal`.
fn remaking(me: ReplicaId, journal: &Arc<Watched>) -> Remake {
    let journal = Arc::clone(journal);
    Arc::new(move || {
        let kept: Arc<dyn Log> = journal.clone();
        let (opened, recovered) = LogJournal::open(kept)?;
        let vr = Vr::restart(&configuration(&ids(3_u32)), me, options(), recovered.clone(), nonce())?;
        let made: Box<dyn Journal> = Box::new(opened);
        let vr: Box<dyn Consensus> = Box::new(vr);
        Ok((vr, made, recovered))
    })
}

/// The example installed in `scratch` as the host plug-in of member
/// `me`, serving its journal KEPT, which keeps it in its own directory.
fn installed(scratch: &Scratch, me: ReplicaId) -> PathBuf {
    let dir = scratch.path(&format!("kept{}", me.0));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = format!("plugin_example{}", std::env::consts::EXE_SUFFIX);
    let manifest = format!("NAME KEPT{}; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE '{exe}';\nHOST JOURNAL KEPT;\n", me.0);
    std::fs::write(dir.join("turborel-plugin.manifest"), manifest).unwrap();
    if std::fs::hard_link(program(), dir.join(&exe)).is_err() {
        std::fs::copy(program(), dir.join(&exe)).unwrap();
    }
    dir
}

/// Member `me`'s database, and its journal. That is the example's KEPT
/// in `scratch` if given, a node of host plug-ins whose driver's halt
/// stops it as a server's does (RULES.md D270), else one in memory that
/// its jobs start it again from.
fn journal_of(me: ReplicaId, plugin: Option<&Scratch>) -> (Database, Box<dyn Journal>, Option<Remake>) {
    let db = Database::new();
    let Some(scratch) = plugin else {
        let journal = Arc::new(Watched::default());
        let kept: Arc<dyn Log> = journal.clone();
        let (opened, _) = LogJournal::open(kept).unwrap();
        return (db, Box::new(opened), Some(remaking(me, &journal)));
    };
    let dir = installed(scratch, me);
    db.set_setting("PLUGINS.DIRECTORIES", &Value::Char(scratch.dir.display().to_string().into())).unwrap();
    db.set_setting("PLUGINS.HOST", &Value::Char(format!("KEPT{}={}", me.0, dir.display()).into())).unwrap();
    let named: Vec<Named> = ids(3_u32).into_iter().map(|id| Named { id, address: format!("m{}", id.0) }).collect();
    let plugs = plugged(&db, &dir, (&named, me)).unwrap();
    let (journal, recovered): (Box<dyn Journal>, Recovered) = (plugs.journal.unwrap())().unwrap();
    assert!(recovered.records.is_empty(), "a journal new");
    (db, journal, None)
}

/// Member `me` of a group of three linked by `links`, its database run as
/// its jobs on their own threads, its journal as `journal_of` makes it.
fn member(me: ReplicaId, (links, muted): (&Links, &Muted), plugin: Option<&Scratch>) -> Member {
    let inbox: Arc<Inbox> = Arc::default();
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, journal, remake) = journal_of(me, plugin);
    let driver = Driver::new(Parts {
        consensus: Box::new(Vr::new(&configuration(&ids(3_u32)), me, options()).unwrap()),
        journal,
        first: Lsn(0_u64),
        records: Vec::new(),
        delivered: Lsn(0_u64),
        retain_bytes: u64::MAX,
        transport: Arc::new(Within(me, Arc::clone(links), Arc::clone(muted))),
        inbox: Arc::clone(&inbox),
        ticker: Arc::new(Ticks::every(TICK)),
        wait: Arc::new(Blocking { most: TICK }),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::clone(&fs), PathBuf::from("/transfer"))),
    });
    db.set_job_policy(JobPolicy::Automatic).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let job = if let Some(remake) = remake {
        DriverJob::restarting(&db, &driver, TICK, remake).unwrap()
    } else {
        let stopping = db.clone();
        driver.on_halt(Arc::new(move |why| drop(stopping.stop_node(&why.msg))));
        DriverJob::add(&db, &driver, TICK).unwrap()
    };
    db.request_job(job, Duration::ZERO);
    let link = (inbox, db.job_asker(job));
    Member { id: me, driver, db, link }
}

/// A group of three, its frames muted as `muted` says, of host plug-ins
/// installed in `plugin` if given.
fn group(muted: &Muted, plugin: Option<&Scratch>) -> Vec<Member> {
    let links: Links = Arc::default();
    let members: Vec<Member> = ids(3_u32).into_iter().map(|id| member(id, (&links, muted), plugin)).collect();
    let linked = ids(3_u32).into_iter().zip(members.iter().map(|m| m.link.clone())).collect();
    assert!(links.set(linked).is_ok(), "the links are set once");
    members
}

/// Waits until `done`, or panics naming `what` after `within`.
fn until(what: &str, within: Duration, done: &dyn Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < within, "never {what}");
        thread::sleep(Duration::from_millis(5_u64));
    }
}

/// Commits the row `k` to T on the primary of `group` within `within`,
/// trying again while it is refused, unless the primary holds it.
fn committed(group: &[Member], k: u32, within: Duration) {
    until(&format!("committed {k}"), within, &|| {
        let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
        if primary.shown().is_some_and(|keys| keys.contains(&k.to_string())) {
            return true;
        }
        let s = primary.db.session("APP");
        s.run(&format!("INSERT INTO T VALUES ({k})")).and_then(|_| s.commit()).is_ok()
    });
}

/// Mutes the frames of each pair, or no longer.
fn mute(muted: &Muted, pairs: &[(ReplicaId, ReplicaId)], on: bool) {
    let mut set = muted.lock().unwrap_or_else(PoisonError::into_inner);
    for pair in pairs {
        if on {
            set.insert(*pair);
        } else {
            set.remove(pair);
        }
    }
}

/// A group of three, of host plug-ins installed in `plugin` if given,
/// whose primary's database stopped taking changes as a hand-over it was
/// asked failed. The primary hears no acknowledgement for a while and is
/// asked to hand its primacy to a backup. As the hand-over waits, the
/// commit of a transaction whose records a checkpoint wrote is refused,
/// and so is its abort record. The database takes no change from then,
/// each change refused as a connection lost or a commit rolled back. The
/// other backup is heard again, but never the one asked, so the hand-over
/// fails a view timeout later. It gives the group, the primary, and
/// whether the row 2 was told committed.
fn stopped_as_a_hand_over_failed(plugin: Option<&Scratch>) -> (Vec<Member>, ReplicaId, bool) {
    let muted = Muted::default();
    let group = group(&muted, plugin);
    until("made T", PATIENCE, &|| {
        let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
        primary.db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").is_ok() || primary.shown().is_some()
    });
    committed(&group, 1, PATIENCE);
    let primary = group.iter().find(|m| m.driver.serving().is_some()).unwrap();
    let mut backups = group.iter().filter(|m| m.id != primary.id).map(|m| m.id);
    let (asked, other) = (backups.next().unwrap(), backups.next().unwrap());
    let open = primary.db.session("APP");
    open.run("INSERT INTO T VALUES (3)").unwrap();
    // A checkpoint writes the records the transaction holds to the log.
    primary.db.checkpoint().unwrap();
    // A few heartbeats, so each backup acknowledged every record committed.
    thread::sleep(TICK * 4_u32);
    mute(&muted, &[(asked, primary.id), (other, primary.id)], true);
    let before = primary.driver.log().end();
    let two = thread::scope(|scope| {
        let pending = scope.spawn(|| {
            let s = primary.db.session("APP");
            s.run("INSERT INTO T VALUES (2)").and_then(|_| s.commit())
        });
        until("2 appended", PATIENCE, &|| primary.driver.log().end() > before);
        let handing = scope.spawn(|| primary.db.hand_over(asked.0));
        thread::sleep(TICK * 4_u32);
        assert!(!handing.is_finished(), "the hand-over is taken and waits");
        assert!(open.commit().is_err(), "a commit refused as the hand-over waits");
        let stopped = primary.db.log_failure().map(|e| e.sqlstate());
        assert_eq!(stopped, Some(SqlState::CONNECTION_FAILURE), "its abort record refused as a connection lost");
        let probe = primary.db.session("APP");
        let refused = probe.run("INSERT INTO T VALUES (4)").and_then(|_| probe.commit()).unwrap_err();
        let state = refused.sqlstate();
        assert!(state.class() == "08" || state.class() == "40", "a known refusal: {refused}");
        mute(&muted, &[(other, primary.id)], false);
        assert!(handing.join().unwrap().is_err(), "the hand-over failed, the member asked never caught up");
        pending.join().unwrap().is_ok()
    });
    mute(&muted, &[(asked, primary.id)], false);
    let id = primary.id;
    (group, id, two)
}

/// Waits until each of `members` holds row 1, 5 and, if told committed,
/// 2, and neither row of a change refused, 3 or 4. Then settles every
/// driver of `group`.
fn hold_what_was_committed(group: &[Member], members: &[&Member], two: bool) {
    for m in members {
        until(&format!("member {} holds what was committed", m.id.0), PATIENCE, &|| {
            m.shown().is_some_and(|keys| {
                let holds = |k: &str| keys.iter().any(|h| h == k);
                holds("1") && holds("5") && (!two || holds("2")) && !holds("3") && !holds("4")
            })
        });
    }
    for m in group {
        m.driver.settle(SqlError::new(Code::Api, "[TOOL] the test ends"));
    }
}

/// Verifies: [DESIGN] RULES.md D1618, D1258, D1429, D1413. A group of
/// three whose primary's database stopped taking changes as a hand-over
/// failed (`stopped_as_a_hand_over_failed`). The primary served on. With
/// no reopen by hand it is started again in place, the group changes its
/// view, and a row commits within a bound. No row told committed is
/// lost, and no row of a change refused is held. Regression test
/// (R-TEST-7). The primary served on refusing every change until it was
/// opened again by hand, a group with no writer.
#[test]
fn a_primary_whose_changes_stopped_as_a_hand_over_failed_is_started_again() {
    let (group, _, two) = stopped_as_a_hand_over_failed(None);
    committed(&group, 5, WRITERLESS);
    hold_what_was_committed(&group, &group.iter().collect::<Vec<_>>(), two);
}

/// Verifies: [DESIGN] RULES.md D1618, D270. As the test before, the
/// group's journals the example plug-in's KEPT, each in a process of its
/// own, so no node is started again in place. The primary whose database
/// stopped taking changes stops its node, told why, as a plug-in's
/// failure stops it. The other two change the view, and a row commits
/// within the same bound. Each holds every row told committed and none
/// of a change refused. Regression test (R-TEST-7). The primary of host
/// plug-ins served on refusing every change, a group with no writer.
#[test]
fn a_primary_of_host_plugins_whose_changes_stopped_stops_its_node() {
    let scratch = Scratch::new("replication-stopped-plugin-primary");
    let (group, primary, two) = stopped_as_a_hand_over_failed(Some(&scratch));
    let stopped = group.iter().find(|m| m.id == primary).unwrap();
    let told = |why: String| why.contains("stopped taking changes while it served");
    until("the node stopped", WRITERLESS, &|| stopped.db.host_stopped().ok().flatten().is_some_and(told));
    committed(&group, 5, WRITERLESS);
    let others: Vec<&Member> = group.iter().filter(|m| m.id != primary).collect();
    hold_what_was_committed(&group, &others, two);
}

/// A group of three whose primary's database stopped taking changes as a
/// change of members to the primary alone waits. A transaction's records
/// are in the log, and the backups' answers are dropped, so the change's
/// mark waits uncommitted. The commit is refused, and its abort record
/// too. The primary is not halted while the mark waits, its database not
/// opened again. The answers are then heard again. It gives the group,
/// the primary, and the primary's service before the change.
fn stopped_as_it_reconfigures(muted: &Muted) -> (Vec<Member>, ReplicaId, u64) {
    let group = group(muted, None);
    until("made T", PATIENCE, &|| {
        let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
        primary.db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").is_ok() || primary.shown().is_some()
    });
    committed(&group, 1, PATIENCE);
    let primary = group.iter().find(|m| m.driver.serving().is_some()).unwrap();
    let answers: Vec<(ReplicaId, ReplicaId)> = group.iter().filter(|m| m.id != primary.id).map(|m| (m.id, primary.id)).collect();
    let open = primary.db.session("APP");
    open.run("INSERT INTO T VALUES (3)").unwrap();
    primary.db.checkpoint().unwrap();
    thread::sleep(TICK * 4_u32);
    let service = primary.db.login_service().unwrap();
    mute(muted, &answers, true);
    let before = primary.driver.log().end();
    thread::scope(|scope| {
        let changing = scope.spawn(|| primary.db.reconfigure(&format!("{}=m{}:7423", primary.id.0, primary.id.0)));
        until("the mark appended", PATIENCE, &|| primary.driver.log().end() > before);
        assert!(open.commit().is_err(), "a commit refused as the mark waits");
        let stopped = primary.db.log_failure().map(|e| e.sqlstate());
        assert_eq!(stopped, Some(SqlState::CONNECTION_FAILURE), "its abort record refused as a connection lost");
        thread::sleep(TICK * 20_u32);
        assert_eq!(primary.db.login_service().ok(), Some(service), "not halted, nor opened again, as the mark waits");
        mute(muted, &answers, false);
        let ran = changing.join().unwrap();
        assert!(ran.as_ref().map_or_else(|e| e.sqlstate() == SqlState::CONNECTION_FAILURE, |()| true), "{ran:?}");
    });
    let id = primary.id;
    (group, id, service)
}

/// Verifies: [DESIGN] RULES.md D2941, D1618, D2934. A group of three whose
/// primary's database stopped taking changes as a change of members to it
/// alone waits (`stopped_as_it_reconfigures`). Once the change commits the
/// primary enters its epoch, its database opened again once, and serves
/// alone, taking a row. It holds every row committed and none of the
/// transaction refused. Regression test (R-TEST-7). The driver's job
/// halted the primary as the mark waited, its database opened again by the
/// halt and again by the epoch, and its backups changed the view.
#[test]
fn a_primary_whose_changes_stopped_as_it_reconfigures_is_not_halted() {
    let muted = Muted::default();
    let (group, id, service) = stopped_as_it_reconfigures(&muted);
    let primary = group.iter().find(|m| m.id == id).unwrap();
    until("opened again", PATIENCE, &|| primary.db.login_service().is_ok_and(|s| s > service));
    committed(&group, 5, PATIENCE);
    assert_eq!(primary.db.login_service().ok(), Some(service + 1), "opened again once, as it entered the epoch");
    let keys = primary.shown().unwrap();
    assert!(keys == ["1", "5"], "{keys:?}");
    for m in &group {
        m.driver.settle(SqlError::new(Code::Api, "[TOOL] the test ends"));
    }
}
