//! A group of three whose members keep their journals in their databases'
//! directories, as a node keeps them (`GroupLogs::in_files`), deposed,
//! killed whole and held by STORAGE.MAX_BYTES (RULES.md D4313, D3640,
//! D57). A deposed primary's database is opened again in place, and its
//! journal begins segments after it as before, so the log is cut by
//! retention and stays within the limit. A group whose members' limits
//! refused their openings again takes changes once the limits are raised,
//! after a deposition and after the whole group was killed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use turborel::diagnostics::{Diagnostics, Event};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{FileLogOptions, Log};
use turborel::threads::{JobAsker, JobPolicy};
use turborel::value::Value;
use turborel_replication::driver::{Blocking, Inbox, Retention, Ticks, Unwatched};
use turborel_replication::{Driver, DriverJob, GroupLogs, Joined, Make, ReplicaId, Transport, WholeFiles};
use turborel_test_support::database::{number, rows};

use crate::common::{Settles, config, ids, make_vr};

/// The interval of a tick, long enough that a backup on a loaded machine
/// still hears its primary.
const TICK: Duration = Duration::from_millis(20_u64);

/// The longest a test waits for the group to come to what it looks for.
const PATIENCE: Duration = Duration::from_secs(90_u64);

/// The bytes of a segment of each journal, small, so the rows the tests
/// load fill many.
const SEGMENT: u64 = 16_384;

/// The characters of each value of W.
const WIDTH: usize = 200;

/// The rows a test first loads.
const LOADED: u32 = 2_000;

/// Half of them, loaded before and after a deposition.
const HALF: u32 = 1_000;

/// What sends a member's frames, and asks for its driver's job.
type Link = (Arc<Inbox>, JobAsker);

/// The group's links, by replica, once all are made, and the member cut
/// off from the others (0 for none).
#[derive(Clone, Default)]
struct Links {
    all: Arc<OnceLock<Vec<(ReplicaId, Link)>>>,
    cut: Arc<AtomicU32>,
}

/// A transport within the process, of the member `0`. A frame to or from
/// the member cut off is lost.
struct Within(ReplicaId, Links);

impl Transport for Within {
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        let cut = self.1.cut.load(Ordering::SeqCst);
        if cut == self.0.0 || cut == to.0 {
            return Ok(());
        }
        let all = self.1.all.get().ok_or_else(|| SqlError::new(Code::Api, "[TOOL] the links are not made yet"))?;
        let (inbox, asker) =
            all.iter().find(|(id, _)| *id == to).map(|(_, l)| l).ok_or_else(|| SqlError::new(Code::Api, "[TOOL] no member"))?;
        inbox.push(self.0, frame.to_vec());
        asker.ask();
        Ok(())
    }
    fn members(&self) -> Vec<ReplicaId> {
        ids(3_u32)
    }
}

/// The group's log storage, shared with the member that made it, as a
/// node shares it.
struct Shared(Arc<GroupLogs>);

impl LogStorage for Shared {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn open(&self, place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        self.0.open(place)
    }
    fn exists(&self, place: &StorePlace<'_>) -> Result<bool> {
        self.0.exists(place)
    }
    fn create(&self, place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        self.0.create(place)
    }
}

/// The failures a member's database told.
#[derive(Clone, Default)]
struct Failures(Arc<Mutex<Vec<String>>>);

impl Diagnostics for Failures {
    fn event(&self, event: &Event) {
        if let Event::Failed(e) = event {
            self.0.lock().unwrap().push(e.msg.clone());
        }
    }
}

/// A member, its files on `fs`.
struct Member {
    driver: Arc<Driver>,
    _settles: Settles,
    db: Database,
    fs: Arc<dyn FileSystem>,
    failures: Failures,
    link: Link,
}

/// Member `me` on `fs`, of a new group if `new`, linked by `links`, its
/// database given the settings `given` before it opens and run as its jobs.
fn member(me: ReplicaId, fs: &Arc<dyn FileSystem>, links: &Links, (new, given): (bool, &[(&str, Value)])) -> Member {
    let inbox: Arc<Inbox> = Arc::default();
    let joined = Joined {
        transport: Arc::new(Within(me, links.clone())),
        inbox: Arc::clone(&inbox),
        ticker: Arc::new(Ticks::every(TICK)),
        wait: Arc::new(Blocking { most: TICK }),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::clone(fs), PathBuf::from("/transfer"))),
    };
    let make: Make = Arc::new(|of, replica, held| Ok(make_vr(of, replica, held)));
    let options = FileLogOptions { segment_size: SEGMENT, ..FileLogOptions::default() };
    let logs = Arc::new(GroupLogs::in_files(options, (&config(3_u32), me), make, (joined, Retention { bytes: SEGMENT }), new));
    let db = Database::new();
    let failures = Failures::default();
    db.set_diagnostics(Box::new(failures.clone())).unwrap();
    db.set_job_policy(JobPolicy::Automatic).unwrap();
    for (name, value) in given {
        db.set_setting(name, value).unwrap();
    }
    db.set_log_storage(Box::new(Shared(Arc::clone(&logs)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    let driver = logs.driver().unwrap();
    driver.join(holds).unwrap();
    let job = DriverJob::restarting(&db, &driver, TICK, logs.remake().unwrap()).unwrap();
    db.request_job(job, Duration::ZERO);
    let link = (inbox, db.job_asker(job));
    Member { _settles: Settles(Arc::clone(&driver)), driver, db, fs: Arc::clone(fs), failures, link }
}

/// A group of three on `disks`, new if `new`, each database given `given`.
fn group(disks: &[Arc<dyn FileSystem>], new: bool, given: &[(&str, Value)]) -> (Vec<Member>, Links) {
    let links = Links::default();
    let members: Vec<Member> = ids(3_u32).into_iter().zip(disks).map(|(id, fs)| member(id, fs, &links, (new, given))).collect();
    let linked = ids(3_u32).into_iter().zip(members.iter().map(|m| m.link.clone())).collect();
    assert!(links.all.set(linked).is_ok(), "the links are set once");
    (members, links)
}

/// Three disks in memory.
fn disks() -> Vec<Arc<dyn FileSystem>> {
    (0..3).map(|_| -> Arc<dyn FileSystem> { Arc::new(MemoryFileSystem::new()) }).collect()
}

/// What each member is told before it opens: replays that spill, and no
/// checkpoint but those asked, so an opening again replays every change.
fn spilling() -> Vec<(&'static str, Value)> {
    vec![
        ("MEMORY.WORK_BYTES", number(65_536_i64)),
        ("CHECKPOINT.AFTER_BYTES", number(i64::MAX)),
        ("CHECKPOINT.AFTER_CHANGES", number(i64::MAX)),
    ]
}

/// Waits until `done`, or panics naming `what` and the drivers after
/// `PATIENCE`.
fn until(group: &[Member], what: &str, done: &dyn Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        let drivers: Vec<String> = group.iter().map(seen).collect();
        assert!(began.elapsed() < PATIENCE, "never {what}: {drivers:?}");
        thread::sleep(Duration::from_millis(10_u64));
    }
}

/// What `m` shows of itself, for a test that fails.
fn seen(m: &Member) -> String {
    let login = m.db.login_service().err().map(|e| e.msg);
    let failures = m.failures.0.lock().unwrap();
    let last: Vec<&String> = failures.iter().rev().take(3).collect();
    let limit = (m.db.setting("STORAGE.MAX_BYTES").ok(), Standby::space(&m.db).map(|s| (s.max, s.used, s.reserve)));
    format!(
        "{}, rejoining {}, failed {:?}, login {login:?}, told {last:?}, limit {limit:?}",
        m.driver.describe(),
        m.driver.rejoining(),
        m.driver.failed()
    )
}

/// The member serving as primary, if one serves and takes logins.
fn primary(group: &[Member]) -> Option<&Member> {
    group.iter().find(|m| m.driver.serving().is_some() && !m.driver.rejoining() && m.db.login_service().is_ok())
}

/// The rows of W a member's database shows, if it shows them.
fn counted(m: &Member) -> Option<u32> {
    rows(&m.db.session("APP"), "SELECT COUNT(*) FROM W").ok().and_then(|r| r.first().and_then(|n| n.parse().ok()))
}

/// Makes W on the primary, again while a view change refuses it.
fn made(group: &[Member]) {
    until(group, "made W", &|| {
        let Some(p) = primary(group) else { return false };
        let made = format!("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE W (K INTEGER, V CHAR({WIDTH}))");
        p.db.schema(&made).is_ok() || counted(p).is_some()
    });
}

/// Commits rows `first` to `first + count` to W on the primary, 100 at a
/// time, each batch tried again while it is refused, unless the primary
/// holds its last row, as a commit in doubt may have committed.
fn loaded(group: &[Member], first: u32, count: u32) {
    for from in (first..first + count).step_by(100) {
        let to = (from + 100).min(first + count);
        until(group, &format!("loaded {from}"), &|| {
            let Some(p) = primary(group) else { return false };
            let held = format!("SELECT COUNT(*) FROM W WHERE K = {}", to - 1);
            if rows(&p.db.session("APP"), &held).is_ok_and(|r| r == ["1"]) {
                return true;
            }
            let s = p.db.session("APP");
            let v = "v".repeat(WIDTH);
            (from..to).try_for_each(|k| s.run(&format!("INSERT INTO W VALUES ({k}, '{v}')")).map(|_| ())).and_then(|()| s.commit()).is_ok()
        });
    }
}

/// Every member holds `count` rows of W.
fn held(group: &[Member], count: u32) {
    for m in group {
        until(group, &format!("member holding {count}"), &|| counted(m) == Some(count));
    }
}

/// The primary cut off from the others until another serves, then linked
/// again, and its database deposed and opened again in place.
fn deposed(group: &[Member], links: &Links) -> usize {
    let index = group.iter().position(|m| m.driver.serving().is_some()).unwrap();
    links.cut.store(u32::try_from(index + 1).unwrap(), Ordering::SeqCst);
    until(group, "another serving", &|| group.iter().enumerate().any(|(n, m)| n != index && m.driver.serving().is_some()));
    links.cut.store(0, Ordering::SeqCst);
    until(group, "the deposed one following", &|| group[index].driver.serving().is_none());
    index
}

/// The failures `m` told of a segment of its log it could not begin.
fn unbegun(m: &Member) -> Vec<String> {
    m.failures.0.lock().unwrap().iter().filter(|f| f.contains("could not begin a segment")).cloned().collect()
}

/// The segments of `m`'s journal, by number.
fn segments(m: &Member) -> Vec<u64> {
    let names = m.fs.read_dir(Path::new("/db/log")).unwrap();
    let number = |p: &PathBuf| p.file_stem()?.to_str()?.strip_prefix("segment-")?.parse().ok();
    let mut numbers: Vec<u64> = names.iter().filter_map(number).collect();
    numbers.sort_unstable();
    numbers
}

/// Verifies: [DESIGN] RULES.md D4313, D4315, D3824, D57 [VRR §4.2]. In a group of
/// three keeping its journals in its directories, the primary is cut off
/// until another serves, and its database is deposed and opened again in
/// place. A session begun on it before is refused a change after. The
/// group then commits rows filling many segments. Every member, the one
/// deposed among them, begins segments as its journal fills, and none is
/// told a segment it could not begin. Each member's checkpoint then cuts
/// its log, even where its retention lets every record go (D4315).
/// Regression test (R-TEST-7). The journal was kept through the files of
/// the database's first service, whose end fenced them, so after the first
/// opening again in place it never began a segment, its last grew without
/// end, and retention could cut nothing, until STORAGE.MAX_BYTES stopped
/// the group.
#[test]
fn a_deposed_primary_s_journal_begins_segments_after_it_is_opened_again() {
    let (group, links) = group(&disks(), true, &[]);
    made(&group);
    loaded(&group, 0, 100);
    let first = group.iter().position(|m| m.driver.serving().is_some()).unwrap();
    let early = group[first].db.session("APP");
    rows(&early, "SELECT COUNT(*) FROM W").unwrap();
    let index = deposed(&group, &links);
    assert_eq!(index, first);
    let late = early.run("INSERT INTO W VALUES (-1, 'late')").and_then(|_| early.commit());
    assert!(late.is_err(), "a session of the service ended takes no change");
    loaded(&group, 100, LOADED);
    held(&group, 100 + LOADED);
    for m in &group {
        m.db.checkpoint().unwrap();
    }
    for m in &group {
        until(&group, "a member's log cut", &|| segments(m).first().is_some_and(|&n| n > 0));
    }
    for m in &group {
        assert_eq!(unbegun(m), Vec::<String>::new(), "{}", m.driver.describe());
        let numbers = segments(m);
        assert!(numbers.last().is_some_and(|&n| n > 10), "the journal began segments as it filled: {numbers:?}");
    }
}

/// Every member's STORAGE.MAX_BYTES set to leave less room than the spill
/// files of an opening again take, and every driver halted as a full disk
/// halts it, so each opening again is refused (SQLSTATE 53100) and the
/// group has no quorum. It stays so a while.
fn refused_whole(group: &[Member]) {
    for m in group {
        let space = Standby::space(&m.db).unwrap();
        m.db.set_setting("STORAGE.MAX_BYTES", &number(space.used + space.reserve + 65_536)).unwrap();
    }
    for m in group {
        m.driver.halt(SqlError::new(Code::Io, "[TOOL] started again in place, as a full disk starts it"));
    }
    for m in group {
        until(group, "its opening refused a spill", &|| m.driver.failed().is_some_and(|e| e.code == Code::Resources));
    }
    thread::sleep(TICK * 50_u32);
    assert!(primary(group).is_none(), "no member serves while every opening is refused");
}

/// Every member's limit raised, as an operator raises it.
fn raised(group: &[Member]) {
    for m in group {
        m.db.set_setting("STORAGE.MAX_BYTES", &number(0_i64)).unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D4313, D3640, D57 [VRR §4.3]. A group of
/// three keeping its journals in its directories, its members' work areas
/// small so an opening again spills, loads rows, and its primary is
/// deposed. Then every member's limit is set to leave no room for those
/// spills, and every member is started again in place, so every opening is
/// refused and no member serves. Once the limits are raised, a member
/// serves with a quorum, the group commits rows, and every member holds
/// them. Regression test (R-TEST-7): once deposed, the members never began
/// a segment of their journals again, so after the limits were raised the
/// group took no change for the rest of the run.
#[test]
fn a_group_refused_its_openings_after_a_deposition_takes_changes_once_raised() {
    let given = spilling();
    let (group, links) = group(&disks(), true, &given);
    made(&group);
    loaded(&group, 0, LOADED);
    deposed(&group, &links);
    loaded(&group, LOADED, 100);
    held(&group, LOADED + 100);
    refused_whole(&group);
    raised(&group);
    loaded(&group, LOADED + 100, 100);
    held(&group, LOADED + 200);
    for m in &group {
        assert_eq!(unbegun(m), Vec::<String>::new(), "{}", m.driver.describe());
    }
}

/// Verifies: [DESIGN] RULES.md D4313, D4312, D3640, D57 [VRR §4.3]. A group
/// of three keeping its journals in its directories loads rows, its
/// primary deposed on the way, and is killed whole, its files kept as a
/// kill leaves them. Started again from its files, every member's journal
/// opens. Every member's limit is then set to leave no room for its
/// opening again, and every member is started again in place, so none
/// serves. Once the limits are raised, the group commits rows and every
/// member holds them. The journal a kill leaves past a truncation is the
/// retention tests' (D4312).
#[test]
fn a_group_killed_whole_and_refused_its_openings_takes_changes_once_raised() {
    let given = spilling();
    let disks = disks();
    {
        let (group, links) = group(&disks, true, &given);
        made(&group);
        loaded(&group, 0, HALF);
        deposed(&group, &links);
        loaded(&group, HALF, HALF);
        // Left without a close, as a kill leaves them.
        drop(group);
    }
    let (group, _links) = group(&disks, false, &given);
    loaded(&group, LOADED, 100);
    held(&group, LOADED + 100);
    refused_whole(&group);
    raised(&group);
    loaded(&group, LOADED + 100, 100);
    held(&group, LOADED + 200);
}
