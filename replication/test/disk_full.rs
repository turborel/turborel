//! A member of a group of three whose disk filled, its journal and its
//! database failing, started again in place once the disk has room
//! (RULES.md D57, D1429). Its database was created in its directory as
//! the group was, and never opened from files it held before.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn};
use turborel::threads::{JobAsker, JobPolicy};
use turborel_replication::driver::{Blocking, Inbox, Remake, Ticks, Unwatched};
use turborel_replication::{Consensus, Driver, DriverJob, GroupLogs, Journal, LogJournal, Parts, ReplicaId, Transport, Vr, WholeFiles};
use turborel_test_support::database::rows;
use turborel_test_support::full::FullDisk;
use turborel_test_support::logs::Watched;
use turborel_test_support::replication::configuration;

use crate::common::{ids, nonce, options};

/// The interval of a tick, long enough that a backup of a group on a
/// loaded machine still hears its primary, so a view change is rare. The
/// test holds through one all the same.
const TICK: Duration = Duration::from_millis(20_u64);

/// The longest a test waits for the group to come to what it looks for.
const PATIENCE: Duration = Duration::from_secs(60_u64);

/// A member's inbox, and what asks for its driver's job.
type Link = (Arc<Inbox>, JobAsker);

/// The links of a group's members, by replica, once all are made.
type Links = Arc<OnceLock<BTreeMap<ReplicaId, Link>>>;

/// A transport within the process, of the member `0`: a frame goes into
/// its receiver's inbox, and asks for its driver's job, as a node's
/// transport does as frames arrive.
struct Within(ReplicaId, Links);

impl Transport for Within {
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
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

/// A member: its driver over a journal it can fail, and its database in
/// files on a disk that fills.
struct Member {
    driver: Arc<Driver>,
    db: Database,
    journal: Arc<Watched>,
    disk: Arc<FullDisk>,
    link: Link,
}

impl Member {
    /// Fills its disk, its journal's and its database's, or frees it.
    fn fill(&self, full: bool) {
        self.journal.fail_appends.store(full, Ordering::SeqCst);
        self.journal.fail_syncs.store(full, Ordering::SeqCst);
        self.disk.fill(full);
    }

    /// Whether its database takes logins: it is not being opened again.
    fn takes_logins(&self) -> bool {
        self.db.login_service().is_ok()
    }

    /// T's keys on its database, if it shows them.
    fn shown(&self) -> Option<Vec<String>> {
        rows(&self.db.session("APP"), "SELECT K FROM T ORDER BY K").ok()
    }
}

/// What makes member `me`'s consensus and journal again from `journal`, as
/// its node would start.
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

/// Member `me` of a group of three linked by `links`, its database
/// created in its directory and run as its jobs on their own threads.
fn member(me: ReplicaId, links: &Links) -> Member {
    let inbox: Arc<Inbox> = Arc::default();
    let journal = Arc::new(Watched::default());
    let disk = Arc::new(FullDisk::new());
    let fs: Arc<dyn FileSystem> = disk.clone();
    let kept: Arc<dyn Log> = journal.clone();
    let (opened, _) = LogJournal::open(kept).unwrap();
    let driver = Driver::new(Parts {
        consensus: Box::new(Vr::new(&configuration(&ids(3_u32)), me, options()).unwrap()),
        journal: Box::new(opened),
        first: Lsn(0_u64),
        records: Vec::new(),
        delivered: Lsn(0_u64),
        retain_bytes: u64::MAX,
        transport: Arc::new(Within(me, Arc::clone(links))),
        inbox: Arc::clone(&inbox),
        ticker: Arc::new(Ticks::every(TICK)),
        wait: Arc::new(Blocking { most: TICK }),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::clone(&fs), PathBuf::from("/transfer"))),
    });
    let db = Database::new();
    db.set_job_policy(JobPolicy::Automatic).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let job = DriverJob::restarting(&db, &driver, TICK, remaking(me, &journal)).unwrap();
    db.request_job(job, Duration::ZERO);
    let link = (inbox, db.job_asker(job));
    Member { driver, db, journal, disk, link }
}

/// A group of three, each member's database created in its directory.
fn group() -> Vec<Member> {
    let links: Links = Arc::default();
    let members: Vec<Member> = ids(3_u32).into_iter().map(|id| member(id, &links)).collect();
    let linked = ids(3_u32).into_iter().zip(members.iter().map(|m| m.link.clone())).collect();
    assert!(links.set(linked).is_ok(), "the links are set once");
    members
}

/// Waits until `done`, or panics naming `what` after `PATIENCE`.
fn until(what: &str, done: &dyn Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < PATIENCE, "never {what}");
        thread::sleep(Duration::from_millis(5_u64));
    }
}

/// Commits the row `k` to T on the primary of `group`, trying again while
/// a view change refuses it, unless the primary holds it, as a commit in
/// doubt may have committed.
fn committed(group: &[Member], k: u32) {
    until(&format!("committed {k}"), &|| {
        let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
        if primary.shown().is_some_and(|keys| keys.contains(&k.to_string())) {
            return true;
        }
        let s = primary.db.session("APP");
        s.run(&format!("INSERT INTO T VALUES ({k})")).and_then(|_| s.commit()).is_ok()
    });
}

/// Verifies: [DESIGN] RULES.md D25, D57, D1429. In a group of three whose
/// databases were created in their directories, a backup's disk fills, and
/// its journal and its database fail. It is started again in place, and
/// each try fails of I/O while the disk is full, logins refused as its
/// database is being opened again (SQLSTATE 08004). The primary and the
/// other backup still commit. Once the disk has room, the member is
/// started again with no restart of its node. It takes logins, catches up
/// with what was committed meanwhile, and follows what is committed after.
/// Regression test (R-TEST-7). Its database, created rather than opened
/// from files it held before, was refused each try after the first
/// (SQLCODE -910), so it never served again.
#[test]
fn a_member_whose_disk_filled_serves_again_once_it_has_room() {
    let group = group();
    // Made on the primary serving, again if a view change refused it.
    until("made T", &|| {
        let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
        primary.db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").is_ok() || primary.shown().is_some()
    });
    committed(&group, 1);
    let full = group.iter().find(|m| m.driver.serving().is_none()).unwrap();
    until("caught up before", &|| full.shown().is_some_and(|k| k == ["1"]));

    full.fill(true);
    committed(&group, 2);
    until("its journal failed", &|| !full.takes_logins());
    let refused = full.db.login_service().unwrap_err();
    assert_eq!(refused.sqlstate(), SqlState::CONNECTION_REJECTED, "being opened again: {refused}");
    // Tried again a while, its disk still full.
    thread::sleep(TICK * 100_u32);
    committed(&group, 3);
    assert!(!full.takes_logins(), "not opened again while its disk is full");

    full.fill(false);
    until("serving again", &|| full.driver.failed().is_none() && full.takes_logins());
    until("caught up", &|| full.shown().is_some_and(|k| k == ["1", "2", "3"]));
    committed(&group, 4);
    until("following", &|| full.shown().is_some_and(|k| k == ["1", "2", "3", "4"]));
    for m in &group {
        m.driver.settle(SqlError::new(Code::Api, "[TOOL] the test ends"));
    }
}
