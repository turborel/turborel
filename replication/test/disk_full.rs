//! A member of a group of three whose disk filled, its journal and its
//! database failing, started again in place once the disk has room
//! (RULES.md D57, D1429). Its database was created in its directory as
//! the group was, and never opened from files it held before. So too
//! members whose STORAGE.MAX_BYTES refused the spill files their
//! databases wrote as they were opened again, started again at once as
//! the limit is raised (RULES.md D3422, D3640).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn};
use turborel::threads::{JobAsker, JobPolicy};
use turborel::value::Value;
use turborel_replication::driver::{Blocking, Inbox, Remake, Ticks, Unwatched};
use turborel_replication::{Consensus, Driver, DriverJob, GroupLogs, Journal, LogJournal, Parts, ReplicaId, Transport, Vr, WholeFiles};
use turborel_test_support::database::{number, rows};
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
/// created in its directory with the settings `given` and run as its jobs
/// on their own threads.
fn member(me: ReplicaId, links: &Links, given: &[(&str, Value)]) -> Member {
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
    for (name, value) in given {
        db.set_setting(name, value).unwrap();
    }
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let job = DriverJob::restarting(&db, &driver, TICK, remaking(me, &journal)).unwrap();
    db.request_job(job, Duration::ZERO);
    let link = (inbox, db.job_asker(job));
    Member { driver, db, journal, disk, link }
}

/// A group of three, each member's database created in its directory
/// with the settings `given`.
fn group(given: &[(&str, Value)]) -> Vec<Member> {
    let links: Links = Arc::default();
    let members: Vec<Member> = ids(3_u32).into_iter().map(|id| member(id, &links, given)).collect();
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
/// database is being opened again (SQLSTATE 08T02). The primary and the
/// other backup still commit. Once the disk has room, the member is
/// started again with no restart of its node. It takes logins, catches up
/// with what was committed meanwhile, and follows what is committed after.
/// Regression test (R-TEST-7). Its database, created rather than opened
/// from files it held before, was refused each try after the first
/// (SQLCODE -910), so it never served again.
#[test]
fn a_member_whose_disk_filled_serves_again_once_it_has_room() {
    let group = group(&[]);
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
    assert_eq!(refused.sqlstate(), SqlState::REOPENING, "being opened again: {refused}");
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

/// The rows the test first commits to W, each of `WIDTH` characters.
const LOADED: u32 = 4_000;

/// The characters of each value of W, so the row changes a member's
/// opening again replays pass MEMORY.WORK_BYTES many times over.
const WIDTH: usize = 200;

/// The rows of W a member's database shows, if it shows them.
fn counted(m: &Member) -> Option<String> {
    rows(&m.db.session("APP"), "SELECT COUNT(*) FROM W").ok().and_then(|r| r.into_iter().next())
}

/// Commits `rows_of` rows to W from `first` on the primary of `group`, 200
/// at a time, each batch tried again while a view change refuses it,
/// unless the primary holds its last row, as a commit in doubt may have
/// committed.
fn loaded(group: &[Member], first: u32, rows_of: u32) {
    for from in (first..first + rows_of).step_by(200) {
        let to = (from + 200).min(first + rows_of);
        until(&format!("loaded {from}"), &|| {
            let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
            let held = format!("SELECT COUNT(*) FROM W WHERE K = {}", to - 1);
            if rows(&primary.db.session("APP"), &held).is_ok_and(|r| r == ["1"]) {
                return true;
            }
            let s = primary.db.session("APP");
            let v = "v".repeat(WIDTH);
            (from..to).try_for_each(|k| s.run(&format!("INSERT INTO W VALUES ({k}, '{v}')")).map(|_| ())).and_then(|()| s.commit()).is_ok()
        });
    }
}

/// Verifies: [DESIGN] RULES.md D1429, D3422, D3640, D3641. In a group of three
/// whose members' MEMORY.WORK_BYTES is its least, the primary commits
/// rows whose changes pass it many times over, and each backup applies
/// them. Each backup's STORAGE.MAX_BYTES is then set to leave less room
/// than the spill files of those changes take, and each is started again
/// in place, as a full disk starts it. Its database's opening again spills
/// the changes it replays, which the limit refuses (SQLSTATE 53100), so
/// its driver halts of that refusal, and the primary is left with no
/// quorum. It stays so while the limit stands, and a login there is
/// refused with SQLSTATE 53100, naming the limit and that the database
/// waits to be opened again, not with 08T02 (D3641). Once each backup's limit is
/// lifted, each is started again, takes logins and holds every row, and
/// the primary, followed by a quorum again, commits more that each backup
/// applies. Regression test (R-TEST-7). A driver halted of a limit on
/// resources was never started again, so a group whose backups met their
/// limits as they applied or opened again lost its quorum for good, even
/// once the limits were raised, and a login there was refused with 08T02
/// as if the wait were a moment's.
#[test]
fn backups_refused_a_spill_resume_once_their_limit_is_raised() {
    let given = [
        ("MEMORY.WORK_BYTES", number(65_536_i64)),
        ("CHECKPOINT.AFTER_BYTES", number(i64::MAX)),
        ("CHECKPOINT.AFTER_CHANGES", number(i64::MAX)),
    ];
    let group = group(&given);
    until("made W", &|| {
        let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
        let made = format!("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE W (K INTEGER, V CHAR({WIDTH}))");
        primary.db.schema(&made).is_ok() || counted(primary).is_some()
    });
    loaded(&group, 0, LOADED);
    let backups: Vec<&Member> = group.iter().filter(|m| m.driver.serving().is_none()).collect();
    assert_eq!(backups.len(), 2, "two backups");
    for m in &backups {
        until("applied", &|| counted(m).is_some_and(|n| n == LOADED.to_string()));
    }

    for m in &backups {
        let space = Standby::space(&m.db).unwrap();
        let max = space.used + space.reserve + 65_536;
        m.db.set_setting("STORAGE.MAX_BYTES", &number(max)).unwrap();
        m.driver.halt(SqlError::new(Code::Io, "[TOOL] started again in place, as a full disk starts it"));
    }
    for m in &backups {
        until("its opening refused a spill", &|| m.driver.failed().is_some_and(|e| e.code == Code::Resources));
        // [DESIGN] RULES.md D3641. A login meets the refusal, not a moment's wait.
        until("a login refused for room", &|| m.db.login_service().is_err_and(|e| e.sqlstate() == SqlState::DISK_FULL));
    }
    // Tried again a while, the limit still in place.
    thread::sleep(TICK * 100_u32);
    for m in &backups {
        let refused = m.db.login_service().unwrap_err();
        assert_eq!((refused.code, refused.sqlstate()), (Code::Resources, SqlState::DISK_FULL), "{refused}");
        assert!(refused.msg.contains("STORAGE.MAX_BYTES") && refused.msg.contains("opened again"), "{refused}");
        let failed = m.driver.failed().map(|e| e.msg).unwrap_or_default();
        assert!(failed.is_empty() || failed.contains("opened again"), "the job's failure says the opening waits: {failed}");
    }

    for m in &backups {
        m.db.set_setting("STORAGE.MAX_BYTES", &number(0_i64)).unwrap();
    }
    for m in &backups {
        until("serving again", &|| m.driver.failed().is_none() && m.takes_logins());
        until("holding every row", &|| counted(m).is_some_and(|n| n == LOADED.to_string()));
    }
    loaded(&group, LOADED, 200);
    for m in &backups {
        until("following", &|| counted(m).is_some_and(|n| n == (LOADED + 200).to_string()));
    }
    for m in &group {
        m.driver.settle(SqlError::new(Code::Api, "[TOOL] the test ends"));
    }
}
