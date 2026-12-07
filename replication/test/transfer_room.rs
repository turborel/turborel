//! Members of a group of three whose STORAGE.MAX_BYTES keeps them from
//! catching up (RULES.md D1483, D3423, D3640, D3660 to D3662, D4270,
//! D4271). A member whose state transfer its limit refuses says the least
//! limit that admits it, and installs the transfer as soon as its limit is
//! raised, with no restart. Refused again after a raise, as the export
//! grew, it says at once what it needs now.
//! A member whose driver failed still tells the group its room, so the
//! primary judges it by its limit as it now stands.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn};
use turborel::threads::{JobAsker, JobPolicy};
use turborel_replication::driver::{Blocking, Inbox, Remake, Ticker, Ticks, Watch};
use turborel_replication::{
    Consensus, Driver, DriverJob, GroupLogs, Journal, LogJournal, PageDifferences, Parts, ReplicaEvent, ReplicaId, Transport, Vr,
};
use turborel_test_support::database::{number, rows};
use turborel_test_support::logs::Watched;
use turborel_test_support::replication::configuration;

use crate::common::{Settles, ids, nonce, options};

/// The interval of a tick, long enough that a backup of a group on a
/// loaded machine still hears its primary, so a view change is rare.
const TICK: Duration = Duration::from_millis(20_u64);

/// The longest a test waits for the group to come to what it looks for.
const PATIENCE: Duration = Duration::from_secs(60_u64);

/// A member's inbox, and what asks for its driver's job.
type Link = (Arc<Inbox>, JobAsker);

/// The group's links, by replica once all are made, the member cut off
/// from the others, if one is, and what the members' drivers told, with
/// when, to show should a wait run out.
#[derive(Default)]
struct Net {
    links: OnceLock<BTreeMap<ReplicaId, Link>>,
    cut: Mutex<Option<ReplicaId>>,
    began: OnceLock<Instant>,
    trace: Mutex<Vec<String>>,
}

impl Net {
    /// Notes `what` of member `who`, with the milliseconds since the first
    /// note.
    fn note(&self, who: ReplicaId, what: &str) {
        let since = self.began.get_or_init(Instant::now).elapsed().as_millis();
        self.trace.lock().unwrap_or_else(PoisonError::into_inner).push(format!("{since:>7} ms  {}  {what}", who.0));
    }
}

/// A transport within the process, of the member `0`: a frame goes into
/// its receiver's inbox, and asks for its driver's job, as a node's
/// transport does as frames arrive. A frame to or from the member cut off
/// is lost.
struct Within(ReplicaId, Arc<Net>);

impl Transport for Within {
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        let cut = *self.1.cut.lock().unwrap_or_else(PoisonError::into_inner);
        if cut == Some(self.0) || cut == Some(to) {
            return Ok(());
        }
        let link = self.1.links.get().and_then(|all| all.get(&to));
        let (inbox, asker) = link.ok_or_else(|| SqlError::new(Code::Api, format!("[TOOL] replica {} is no member", to.0)))?;
        inbox.push(self.0, frame.to_vec());
        asker.ask();
        Ok(())
    }
    fn members(&self) -> Vec<ReplicaId> {
        ids(3_u32)
    }
}

/// Ticks of a real interval, or none at all while held, so nothing a
/// member does waits out ticks of its own.
struct Holdable(Ticks, AtomicBool);

impl Ticker for Holdable {
    fn take(&self) -> u64 {
        let due = self.0.take();
        if self.1.load(Ordering::SeqCst) { 0 } else { due }
    }
    fn take_before(&self, at: Instant) -> u64 {
        let due = self.0.take_before(at);
        if self.1.load(Ordering::SeqCst) { 0 } else { due }
    }
    fn period(&self) -> Option<Duration> {
        self.0.period()
    }
}

/// What member `me`'s driver told, noted in the group's trace, and the
/// state transfers it was refused room for: from whom, the bytes of the
/// export, and the limit it would need.
struct Seen {
    me: ReplicaId,
    net: Arc<Net>,
    refused: Mutex<Vec<(ReplicaId, u64, u64)>>,
}

impl Watch for Seen {
    fn committed(&self, _window: (Lsn, Lsn), _log: &[turborel_replication::Record]) {}
    fn serving(&self, view: u64) {
        self.net.note(self.me, &format!("serving view {view}"));
    }
    fn stopped(&self) {
        self.net.note(self.me, "stopped");
    }
    fn outcome(&self, _at: Lsn, _record: &[u8], _kept: Option<bool>) {}
    fn event(&self, event: &ReplicaEvent) {
        self.net.note(self.me, &format!("{event:?}"));
    }
    fn installed(&self, at: Lsn) {
        self.net.note(self.me, &format!("installed through {}", at.0));
    }
    fn fetching(&self, from: ReplicaId) {
        self.net.note(self.me, &format!("fetching from {}", from.0));
    }
    fn transfer_refused(&self, from: ReplicaId, bytes: u64, needs: u64) {
        self.net.note(self.me, &format!("transfer from {} of {bytes} refused, needs {needs}", from.0));
        self.refused.lock().unwrap().push((from, bytes, needs));
    }
}

/// A member: its driver over its journal, its database in files of its
/// own, and what the test holds of it.
struct Member {
    id: ReplicaId,
    driver: Arc<Driver>,
    /// Settles its driver before its database closes.
    _settles: Settles,
    db: Database,
    link: Link,
    /// Whether its driver may be made again, as a node starts it again.
    refuse: Arc<AtomicBool>,
    /// Its ticks, held or not.
    ticker: Arc<Holdable>,
    /// What its driver told.
    seen: Arc<Seen>,
}

impl Member {
    /// The rows of W its database shows, if it shows them.
    fn counted(&self) -> Option<String> {
        rows(&self.db.session("APP"), "SELECT COUNT(*) FROM W").ok().and_then(|r| r.into_iter().next())
    }

    /// Sets its STORAGE.MAX_BYTES to `max`.
    fn limit(&self, max: u64) {
        self.db.set_setting("STORAGE.MAX_BYTES", &number(max)).unwrap();
    }

    /// The bytes it may still write before its files with the reserve
    /// reach `room` past where they stand: the limit that leaves it so.
    fn room_of(&self, room: u64) -> u64 {
        let space = Standby::space(&self.db).unwrap();
        space.used + space.reserve + room
    }
}

/// What makes member `me`'s consensus and journal again from `journal`, as
/// its node would start, unless `refuse` is set.
fn remaking(me: ReplicaId, journal: &Arc<Watched>, refuse: &Arc<AtomicBool>) -> Remake {
    let (journal, refuse) = (Arc::clone(journal), Arc::clone(refuse));
    Arc::new(move || {
        if refuse.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Io, "[TOOL] its journal cannot be opened yet"));
        }
        let kept: Arc<dyn Log> = journal.clone();
        let (opened, recovered) = LogJournal::open(kept)?;
        let vr = Vr::restart(&configuration(&ids(3_u32)), me, options(), recovered.clone(), nonce())?;
        let made: Box<dyn Journal> = Box::new(opened);
        let vr: Box<dyn Consensus> = Box::new(vr);
        Ok((vr, made, recovered))
    })
}

/// The settings every member's database is created with: a checkpoint
/// every few changes, so the primary soon lets go of the log a member cut
/// off would need.
fn settings() -> [(&'static str, i64); 1] {
    [("CHECKPOINT.AFTER_CHANGES", 100_i64)]
}

/// Member `me` of a group of three linked by `net`, its database created
/// in its own directory and run as its jobs on their own threads. It keeps
/// no log before its last checkpoint, so a member behind it is sent a
/// state transfer, which each stages by page differences where its
/// database's limit counts and bounds it.
fn member(me: ReplicaId, net: &Arc<Net>) -> Member {
    let inbox: Arc<Inbox> = Arc::default();
    let journal = Arc::new(Watched::default());
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let db = Database::new();
    db.set_job_policy(JobPolicy::Automatic).unwrap();
    for (name, value) in settings() {
        db.set_setting(name, &number(value)).unwrap();
    }
    let staging = db.staging_file_system(Arc::clone(&fs)).unwrap();
    let kept: Arc<dyn Log> = journal.clone();
    let (opened, _) = LogJournal::open(kept).unwrap();
    let ticker = Arc::new(Holdable(Ticks::every(TICK), AtomicBool::new(false)));
    let seen = Arc::new(Seen { me, net: Arc::clone(net), refused: Mutex::default() });
    let driver = Driver::new(Parts {
        consensus: Box::new(Vr::new(&configuration(&ids(3_u32)), me, options()).unwrap()),
        journal: Box::new(opened),
        first: Lsn(0_u64),
        records: Vec::new(),
        delivered: Lsn(0_u64),
        retain_bytes: 0,
        transport: Arc::new(Within(me, Arc::clone(net))),
        inbox: Arc::clone(&inbox),
        ticker: ticker.clone(),
        wait: Arc::new(Blocking { most: TICK }),
        watch: seen.clone(),
        transfer: Arc::new(PageDifferences::new(staging, Path::new("/db"))),
    });
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let refuse = Arc::new(AtomicBool::new(false));
    let job = DriverJob::restarting(&db, &driver, TICK, remaking(me, &journal, &refuse)).unwrap();
    db.request_job(job, Duration::ZERO);
    let link = (inbox, db.job_asker(job));
    Member { id: me, _settles: Settles(Arc::clone(&driver)), driver, db, link, refuse, ticker, seen }
}

/// A group of three linked by `net`, holding W, made on its primary.
fn group(net: &Arc<Net>) -> Vec<Member> {
    let members: Vec<Member> = ids(3_u32).into_iter().map(|id| member(id, net)).collect();
    let linked = ids(3_u32).into_iter().zip(members.iter().map(|m| m.link.clone())).collect();
    assert!(net.links.set(linked).is_ok(), "the links are set once");
    until("made W", &|| {
        let Some(primary) = members.iter().find(|m| m.driver.serving().is_some()) else { return false };
        let made = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE W (K INTEGER, V VARCHAR(20000))";
        primary.db.schema(made).is_ok() || primary.counted().is_some()
    });
    members
}

/// Waits until `done`, noting each second where each member of `group`
/// stands in `net`'s trace, or shows the trace and panics naming `what`
/// after `PATIENCE`.
fn traced(group: &[Member], net: &Net, what: &str, done: &dyn Fn() -> bool) {
    let began = Instant::now();
    let mut looked = began;
    net.note(ReplicaId(0), &format!("waiting until {what}"));
    while !done() {
        if looked.elapsed() >= Duration::from_secs(1_u64) {
            looked = Instant::now();
            for m in group {
                let (failed, rows) = (m.driver.failed().map(|e| e.to_string()), m.counted());
                let (holds, committed) = (m.driver.holds().0, m.driver.committed().0);
                let state = format!("{}, holds {holds}, committed {committed}, rows {rows:?}, failed {failed:?}", m.driver.describe());
                net.note(m.id, &state);
            }
        }
        if began.elapsed() >= PATIENCE {
            let trace = net.trace.lock().unwrap_or_else(PoisonError::into_inner).join("\n");
            panic!("never {what}\n{trace}");
        }
        thread::sleep(Duration::from_millis(5_u64));
    }
    net.note(ReplicaId(0), &format!("{what} after {} ms", began.elapsed().as_millis()));
}

/// Waits until `done`, or panics naming `what` after `PATIENCE`.
fn until(what: &str, done: &dyn Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < PATIENCE, "never {what}");
        thread::sleep(Duration::from_millis(5_u64));
    }
}

/// Commits `rows_of` rows of 200 characters to W from `first` on the
/// primary of `group`, 100 at a time, each batch tried again while a view
/// change refuses it, unless the primary holds its last row, as a commit
/// in doubt may have committed.
fn loaded(group: &[Member], first: u32, rows_of: u32) {
    for from in (first..first + rows_of).step_by(100) {
        let to = (from + 100).min(first + rows_of);
        until(&format!("loaded {from}"), &|| {
            let Some(primary) = group.iter().find(|m| m.driver.serving().is_some()) else { return false };
            let held = format!("SELECT COUNT(*) FROM W WHERE K = {}", to - 1);
            if rows(&primary.db.session("APP"), &held).is_ok_and(|r| r == ["1"]) {
                return true;
            }
            inserted(primary, from..to, 200).is_ok()
        });
    }
}

/// Inserts the rows `keys` into W on `m`, each of `width` characters, and
/// commits them, or rolls back and gives the failure.
fn inserted(m: &Member, keys: std::ops::Range<u32>, width: usize) -> Result<()> {
    let s = m.db.session("APP");
    let v = "v".repeat(width);
    let done =
        keys.into_iter().try_for_each(|k| s.run(&format!("INSERT INTO W VALUES ({k}, '{v}')")).map(|_| ())).and_then(|()| s.commit());
    if done.is_err() {
        let _ = s.rollback();
    }
    done
}

/// Raises the limit of `behind`, of `group` linked by `net`, to the one
/// its last refusal told, and again to each one told after, until it holds
/// `rows` rows of W. A refusal told after a raise is of an export the
/// group grew past the one told before.
fn raised_until_holding(group: &[Member], net: &Net, behind: &Member, rows: &str) {
    let mut set = 0;
    loop {
        let (told, bytes, needs) = {
            let refused = behind.seen.refused.lock().unwrap();
            let (_, bytes, needs) = *refused.last().unwrap();
            (refused.len(), bytes, needs)
        };
        set = needs.max(set + 1);
        behind.limit(set);
        let anew = || behind.seen.refused.lock().unwrap().len() > told;
        traced(group, net, "holding every row or told anew", &|| behind.counted().as_deref() == Some(rows) || anew());
        if behind.counted().as_deref() == Some(rows) {
            return;
        }
        let grown = behind.seen.refused.lock().unwrap()[told].1;
        assert!(grown > bytes, "told anew of an export grown past the one told: {grown} against {bytes}");
    }
}

/// Verifies: [DESIGN] RULES.md D3423, D3640, D3660, D3661, D3805, D4270. In a group of
/// three whose members keep no log before their last checkpoint, a backup
/// cut off falls behind what the primary holds, and its STORAGE.MAX_BYTES
/// is set to leave it 64 KiB. Linked again, it fetches a state transfer,
/// which its limit refuses. Its driver tells the refusal, naming the
/// member it fetches from, the bytes of the export and a limit that would
/// admit it, past the one set. Its ticks are held once the group is made,
/// so no wait of its own can have it try again, and it stays behind while the
/// limit stands. Its limit raised to the one told, it fetches again at
/// once, installs the transfer with no restart, holds every row, and
/// follows what the primary commits next. Asking again after a refused
/// room asks no checkpoint, which would change the export the limit was
/// told for. The export it was refused may be one taken before the
/// primary's checkpoint of the last rows, which runs once the export is let
/// go, so the export it fetches again may have grown, and is then told at
/// once with the limit that admits it, to which the limit is raised in
/// turn (D4270). Regression test (R-TEST-7). A
/// refused transfer was tried again only as its wait ran out, whatever the
/// limit did, and the refusal told the operator only of a file, not what
/// the transfer needed.
#[test]
fn a_member_refused_its_transfer_installs_it_once_its_limit_is_raised() {
    let net: Arc<Net> = Arc::default();
    let group = group(&net);
    let behind = group.iter().find(|m| m.driver.serving().is_none()).unwrap();
    behind.ticker.1.store(true, Ordering::SeqCst);
    loaded(&group, 0, 100);
    until("applied", &|| behind.counted().is_some_and(|n| n == "100"));

    *net.cut.lock().unwrap() = Some(behind.id);
    loaded(&group, 100, 1900);
    let set = behind.room_of(65_536);
    behind.limit(set);
    *net.cut.lock().unwrap() = None;
    loaded(&group, 2000, 100);

    until("its transfer refused", &|| !behind.seen.refused.lock().unwrap().is_empty());
    let (from, bytes, needs) = behind.seen.refused.lock().unwrap()[0];
    assert_ne!(from, behind.id, "fetched from another member");
    assert!(bytes > 65_536, "the export passes the room left: {bytes}");
    assert!(needs > set, "a limit past the one set: {needs} against {set}");
    thread::sleep(TICK * 100_u32);
    assert_eq!(behind.counted().as_deref(), Some("100"), "behind while the limit stands");

    raised_until_holding(&group, &net, behind, "2100");
    loaded(&group, 2100, 100);
    until("following", &|| behind.counted().is_some_and(|n| n == "2200"));
}

/// Verifies: [DESIGN] RULES.md D3660, D3661, D4270, D4271. In a group of
/// three, a backup cut off falls behind and its limit refuses the state
/// transfer it fetches once linked again, as above, its ticks held. The
/// group then writes 500 rows more, a batch at a time within the backup's
/// room, and its primary takes a checkpoint, so the export the backup
/// fetches next is larger than the one it was refused. Its limit raised to
/// the one told, it is refused again, and that refusal is told at once,
/// with a limit past the one set. The limit told is the least that admits
/// the export. Raised to one byte short of it, the backup is refused again
/// and told the same export and the same limit, and raised to it, it
/// installs the transfer and holds every row. Regression test (R-TEST-7).
/// A refusal was told at most once a minute whatever the limit did, so the
/// operator who raised the limit to the one told heard nothing of the
/// larger export, and a member whose ticks lagged never fetched again. And
/// the limit told counted the staging the refused fetch let go, so it was
/// past the least by as much as had been staged.
#[test]
fn a_member_refused_again_after_its_limit_is_raised_is_told_at_once() {
    let net: Arc<Net> = Arc::default();
    let group = group(&net);
    let behind = group.iter().find(|m| m.driver.serving().is_none()).unwrap();
    behind.ticker.1.store(true, Ordering::SeqCst);
    loaded(&group, 0, 100);
    until("applied", &|| behind.counted().is_some_and(|n| n == "100"));

    *net.cut.lock().unwrap() = Some(behind.id);
    loaded(&group, 100, 1900);
    behind.limit(behind.room_of(65_536));
    *net.cut.lock().unwrap() = None;
    loaded(&group, 2000, 100);
    until("its transfer refused", &|| !behind.seen.refused.lock().unwrap().is_empty());

    loaded(&group, 2100, 500);
    until("checkpointed", &|| group.iter().find(|m| m.driver.serving().is_some()).is_some_and(|p| p.db.checkpoint().is_ok()));
    let told = |n: usize| behind.seen.refused.lock().unwrap().get(n).copied();
    let (from, first, set) = told(0).unwrap();
    behind.limit(set);
    traced(&group, &net, "told anew", &|| told(1).is_some());
    let (_, grown, needs) = told(1).unwrap();
    assert!(grown > first, "an export grown past the one told: {grown} against {first}");
    assert!(needs > set, "a limit past the one set: {needs} against {set}");
    behind.limit(needs - 1);
    traced(&group, &net, "told a byte short", &|| told(2).is_some());
    assert_eq!(told(2), Some((from, grown, needs)), "the same export and the least limit that admits it");
    behind.limit(needs);
    traced(&group, &net, "holding every row", &|| behind.counted().as_deref() == Some("2600"));
}

/// Verifies: [DESIGN] RULES.md D1483, D3662. In a group of three, a
/// backup's STORAGE.MAX_BYTES is set to leave it almost no room, and the
/// primary refuses a change of a large row with SQLSTATE 53100, naming a
/// member of the group. The backup's driver then fails, and each try to
/// start it again fails too, so it takes no part. Its limit is lifted
/// while it stays failed. The primary hears its room as it now stands and
/// commits the row. The backup's driver started again, it catches up and
/// holds every row the primary holds. The primary hears the backup's room
/// only as the backup next tells it, so a try or two before the refusal may
/// commit the row, and the rows the backup must reach are counted on the
/// primary, not fixed. Regression test (R-TEST-7). A failed driver told the
/// group nothing, so the primary judged the member by the room it told
/// before its limit was raised, and refused every change.
#[test]
fn the_primary_follows_the_room_of_a_failed_member_once_its_limit_is_raised() {
    let net: Arc<Net> = Arc::default();
    let group = group(&net);
    let primary = group.iter().find(|m| m.driver.serving().is_some()).unwrap();
    let short = group.iter().find(|m| m.driver.serving().is_none()).unwrap();
    loaded(&group, 0, 100);
    until("applied", &|| short.counted().is_some_and(|n| n == "100"));

    short.limit(short.room_of(1));
    let refused = Mutex::new(None);
    until("the primary refuses", &|| {
        let mut kept = refused.lock().unwrap();
        *kept = inserted(primary, 100..101, 16_000).err();
        kept.is_some()
    });
    let refused = refused.into_inner().unwrap().unwrap();
    assert_eq!(refused.sqlstate(), SqlState::DISK_FULL, "{refused}");
    assert!(refused.msg.contains("a member of the group"), "{refused}");

    short.refuse.store(true, Ordering::SeqCst);
    short.driver.halt(SqlError::new(Code::Io, "[TOOL] its disk failed"));
    thread::sleep(TICK * 20_u32);
    assert!(short.driver.failed().is_some(), "failed still");

    short.limit(0);
    traced(&group, &net, "the primary commits", &|| inserted(primary, 100..101, 16_000).is_ok());
    assert!(short.driver.failed().is_some(), "failed still");
    short.refuse.store(false, Ordering::SeqCst);
    traced(&group, &net, "started again", &|| short.driver.failed().is_none());
    let held = primary.counted().unwrap();
    assert!(held.parse::<u32>().is_ok_and(|n| n > 100), "{held} rows on the primary");
    traced(&group, &net, "caught up", &|| short.counted().as_ref() == Some(&held));
}
