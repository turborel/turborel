//! A group of the log service as a member holds it (RULES.md D3100 to
//! D3102). A member alone, its journal on files in memory, is driven turn
//! by turn. It answers a writer's claim, appends and syncs, reads the
//! committed records without the service's own, and lets go the records
//! below a floor. Opened again from its files, it knows the claim and the
//! floor. Groups of three, under faults, run in the simulator, the real
//! member behind its network (`simulate_service`). A member turned by its
//! job, halted as its storage limit refuses its journal, is started again
//! in place once it has room (RULES.md D3642).

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::Lsn;
use turborel::threads::JobPolicy;
use turborel_replication::driver::{Blocking, Joined, Ticker, Ticks, Unwatched, Wait};
use turborel_replication::service::{Answer, LogMember, MemberFiles, Refusal, Relay, Request};
use turborel_replication::{Driver, DriverJob, ReplicaId, Transport, WholeFiles};
use turborel_test_support::full::FullDisk;
use turborel_test_support::replication::configuration;
use turborel_test_support::replication::sim::{ServiceReport, plans, simulate_service};
use turborel_test_support::volatile::VolatileFileSystem;

/// A transport of a group of one. It sends nothing.
struct Alone;

impl Transport for Alone {
    fn send(&self, to: ReplicaId, _frame: &[u8]) -> Result<()> {
        Err(SqlError::new(Code::Api, format!("[TOOL] replica {} is no member", to.0)))
    }
    fn members(&self) -> Vec<ReplicaId> {
        vec![ReplicaId(1)]
    }
}

/// A tick at every turn.
struct EveryTurn;

impl Ticker for EveryTurn {
    fn take(&self) -> u64 {
        1
    }
}

/// A sync's wait that moves the driver on itself.
struct Stepping;

impl Wait for Stepping {
    fn wait(&self, driver: &Arc<Driver>) -> Result<()> {
        driver.step_inputs()
    }
}

/// What a member alone is joined to.
fn joined(fs: &Arc<dyn FileSystem>) -> Joined {
    Joined {
        transport: Arc::new(Alone),
        inbox: Arc::default(),
        ticker: Arc::new(EveryTurn),
        wait: Arc::new(Stepping),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::clone(fs), PathBuf::from("/log/g1/transfer"))),
    }
}

/// The member of group 1, alone, kept in `fs`, new if `new`, turned until
/// it serves.
fn member(fs: &Arc<dyn FileSystem>, new: bool) -> LogMember {
    member_at(fs, new, Lsn(0))
}

/// The member of group 1 as `member` makes it, a new group's log beginning
/// after `base`.
fn member_at(fs: &Arc<dyn FileSystem>, new: bool, base: Lsn) -> LogMember {
    let files = MemberFiles {
        fs: Arc::clone(fs),
        dir: PathBuf::from("/log/g1"),
        members: (configuration(&[ReplicaId(1)]), ReplicaId(1)),
        new,
        base,
        retain_bytes: 0,
    };
    let member = LogMember::open(1, &files, joined(fs)).unwrap();
    for _ in 0_u32..500_u32 {
        if member.status().serving {
            break;
        }
        turns(&member, 1);
    }
    assert!(member.status().serving, "{}", member.driver().describe());
    member
}

/// `count` turns of `member`'s driver over its relay.
fn turns(member: &LogMember, count: u32) {
    let relay: &Relay = member.relay();
    for _ in 0..count {
        member.driver().turn(relay).unwrap();
    }
}

/// The claim of writer 7 on `member`, synced: its view and epoch.
fn claimed(member: &LogMember) -> (u64, u64) {
    let claimed = member.handle(&Request::Claim { group: 1, nonce: 7, address: "c1:7400".into(), link: String::new() }, false);
    let Answer::Claimed { view, at } = claimed else { panic!("{claimed:?}") };
    assert_eq!(member.driver().serving(), Some(view));
    turns(member, 3);
    assert_eq!(member.handle(&Request::Sync { group: 1, through: at, view }, true), Answer::Synced(at));
    (view, at.0)
}

/// Verifies: [EXTENSION] RULES.md D3100, D3101, D3102. A member alone,
/// new, serves. A writer's claim takes the position of its record as its
/// epoch, and synced, is committed. A sync naming another view is refused
/// as in doubt. The writer appends at that epoch, and a writer of no claim
/// in force is fenced. The committed records are read without the claim,
/// each at its position. A request of a page node's is refused.
#[test]
fn a_member_serves_the_writer_of_its_claim() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let member = member(&fs, true);
    let (view, epoch) = claimed(&member);
    let ended = member.handle(&Request::Sync { group: 1, through: Lsn(epoch), view: view + 1 }, true);
    let Answer::Refused(Refusal::Failed(why)) = ended else { panic!("{ended:?}") };
    assert!(why.contains("in doubt"), "{why}");
    let records = vec![b"one".to_vec(), b"two".to_vec()];
    let appended = member.handle(&Request::Append { group: 1, epoch, nonce: 7, records: records.clone() }, false);
    assert_eq!(appended, Answer::Appended { view, positions: vec![Lsn(epoch + 1), Lsn(epoch + 2)] });
    let stale = member.handle(&Request::Append { group: 1, epoch: epoch + 9, nonce: 7, records }, false);
    assert_eq!(stale, Answer::Refused(Refusal::Fenced(epoch)));
    turns(&member, 3);
    let read = member.handle(&Request::Read { group: 1, from: Lsn(0), most: 1_u32 << 20_u32 }, false);
    let Answer::Records { committed, records: held } = read else { panic!("{read:?}") };
    assert!(committed >= Lsn(epoch + 2), "{committed:?}");
    assert_eq!(held, [(Lsn(epoch + 1), b"one".to_vec()), (Lsn(epoch + 2), b"two".to_vec())]);
    let status = member.status();
    assert_eq!((status.epoch, status.leader.as_str()), (epoch, "c1:7400"));
    let store = member.handle(&Request::List { group: 1, prefix: String::new() }, false);
    assert!(matches!(store, Answer::Refused(Refusal::Failed(_))));
}

/// Verifies: [DESIGN] RULES.md D4143, D3101. A member alone, on a disk
/// that loses what was not synced, takes a writer's claim and two records
/// committed. It crashes, and opened again from what the disk kept, before
/// any turn and before it serves, it tells no less committed than it told
/// before the crash. Regression test (R-TEST-7). Its relay's file, written
/// as it took the claim alone, named the claim's position, so the member
/// told less committed than it had told.
#[test]
fn a_member_opened_again_after_a_crash_tells_no_less_committed() {
    let volatile = Arc::new(VolatileFileSystem::new());
    let fs: Arc<dyn FileSystem> = Arc::<VolatileFileSystem>::clone(&volatile);
    let member = member(&fs, true);
    let (_, epoch) = claimed(&member);
    // Its relay takes the claim alone, and writes its file then.
    assert_eq!(member.status().committed, Lsn(epoch));
    let records = vec![b"one".to_vec(), b"two".to_vec()];
    let appended = member.handle(&Request::Append { group: 1, epoch, nonce: 7, records }, false);
    assert!(matches!(appended, Answer::Appended { .. }), "{appended:?}");
    turns(&member, 3);
    let told = member.status().committed;
    assert!(told >= Lsn(epoch + 2), "{told:?}");
    drop(member);
    volatile.crash().unwrap();
    let files = MemberFiles {
        fs: Arc::clone(&fs),
        dir: PathBuf::from("/log/g1"),
        members: (configuration(&[ReplicaId(1)]), ReplicaId(1)),
        new: false,
        base: Lsn(0),
        retain_bytes: 0,
    };
    let again = LogMember::open(1, &files, joined(&fs)).unwrap();
    assert!(!again.status().serving, "not serving before a turn");
    assert!(again.committed() >= told, "{:?} < {told:?}", again.committed());
}

/// Verifies: [EXTENSION] RULES.md D3101. A floor lets the records below it
/// go, and a read from before it is refused. Opened again from its files,
/// the member knows the claim and the floor, and a new claim fences the
/// writer of the one before.
#[test]
fn a_member_keeps_its_claim_and_floor() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let member = member(&fs, true);
    let (_, epoch) = claimed(&member);
    let records = vec![b"one".to_vec(), b"two".to_vec()];
    assert!(matches!(
        member.handle(&Request::Append { group: 1, epoch, nonce: 7, records: records.clone() }, false),
        Answer::Appended { .. }
    ));
    let floor = Lsn(epoch + 2);
    assert_eq!(member.handle(&Request::Floor { group: 1, through: floor }, false), Answer::Done);
    turns(&member, 3);
    assert_eq!(member.status().floor, floor);
    let gone = member.handle(&Request::Read { group: 1, from: Lsn(1), most: 1_u32 << 20_u32 }, false);
    let Answer::Refused(Refusal::Failed(why)) = gone else { panic!("{gone:?}") };
    assert!(why.contains("let go"), "{why}");
    drop(member);

    let again = self::member(&fs, false);
    let kept = again.status();
    assert_eq!((kept.epoch, kept.floor), (epoch, floor));
    let next = again.handle(&Request::Claim { group: 1, nonce: 8, address: "c2:7400".into(), link: String::new() }, false);
    let Answer::Claimed { at: later, .. } = next else { panic!("{next:?}") };
    assert!(later.0 > epoch);
    let fenced = again.handle(&Request::Append { group: 1, epoch, nonce: 7, records }, false);
    assert_eq!(fenced, Answer::Refused(Refusal::Fenced(later.0)));
}

/// Verifies: [EXTENSION] RULES.md D3601. A group made new at a base begins
/// its log after it: the first claim takes the position after the base,
/// and the writer's records the positions after that, read back there. A
/// read from before the base is refused, as those records were let go.
/// Opened again from its files, the member begins there still, and a
/// later claim takes the position after the last record.
#[test]
fn a_group_made_at_a_base_begins_its_log_after_it() {
    let base = Lsn(1 << 40);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let member = member_at(&fs, true, base);
    assert_eq!(member.relay().state().through, base);
    let (view, epoch) = claimed(&member);
    assert_eq!(epoch, base.0 + 1, "the claim is the first record");
    let appended = member.handle(&Request::Append { group: 1, epoch, nonce: 7, records: vec![b"one".to_vec()] }, false);
    assert_eq!(appended, Answer::Appended { view, positions: vec![Lsn(base.0 + 2)] });
    turns(&member, 3);
    let read = member.handle(&Request::Read { group: 1, from: Lsn(base.0 + 1), most: 1_u32 << 20_u32 }, false);
    let Answer::Records { records, .. } = read else { panic!("{read:?}") };
    assert_eq!(records, [(Lsn(base.0 + 2), b"one".to_vec())]);
    let before = member.handle(&Request::Read { group: 1, from: Lsn(1), most: 1_u32 << 20_u32 }, false);
    assert!(matches!(&before, Answer::Refused(Refusal::Failed(why)) if why.contains("let go")), "{before:?}");
    drop(member);

    let again = member_at(&fs, true, Lsn(5));
    assert_eq!(again.status().epoch, epoch, "the files win over a base asked again");
    let next = again.handle(&Request::Claim { group: 1, nonce: 8, address: "c2:7400".into(), link: String::new() }, false);
    let Answer::Claimed { at, .. } = next else { panic!("{next:?}") };
    assert!(at.0 > base.0 + 2, "{at:?}");
}

/// Runs `seeds` of `plan` through the log service in the simulator, and
/// fails naming every seed that failed.
fn sweep(plan: &turborel_test_support::replication::sim::Plan, seeds: std::ops::Range<u64>) -> Vec<ServiceReport> {
    let make: turborel_test_support::replication::Make = Arc::new(crate::common::make_vr);
    let (mut reports, mut failures) = (Vec::new(), Vec::new());
    for seed in seeds {
        match simulate_service(seed, plan, &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert_eq!(failures.len(), 0, "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    reports
}

/// Verifies: [EXTENSION] RULES.md D3100, D3101, D3102. Groups of three log
/// members, each the real driver over the real relay, meet lost, doubled
/// and late frames, partitions, crashes and failing disks, in calm runs
/// and in storms. Two writers claim the group in turn and append and sync
/// through the real wire and handler, requests and answers lost, one of
/// them appending before it knows its claim committed, which the service
/// refuses until it is. Every
/// record told synced is committed once, none twice, each after its
/// writer's claim with no other between, and a read gives them all in
/// order. Across the seeds, writers are fenced and syncs held in doubt.
#[test]
fn the_log_service_stays_safe_under_faults() {
    let mut reports = sweep(&plans::three(), 0..60);
    reports.extend(sweep(&plans::storm(), 100..130));
    assert!(reports.iter().all(|r| r.claims > 0 && r.committed > 0), "{reports:?}");
    assert!(reports.iter().map(|r| r.synced).sum::<u64>() > 1000, "{reports:?}");
    assert!(reports.iter().any(|r| r.fenced > 0), "a writer is fenced");
    assert!(reports.iter().any(|r| r.doubted > 0), "a sync is held in doubt");
    assert!(reports.iter().any(|r| r.unsettled > 0), "an append under a claim not committed is refused");
}

/// The interval of a tick of a member turned by its job.
const TICK: Duration = Duration::from_millis(20_u64);

/// The longest a test waits for a member to come to what it looks for.
const PATIENCE: Duration = Duration::from_secs(60_u64);

/// Waits until `done`, or panics naming `what` after `PATIENCE`.
fn until(what: &str, done: &dyn Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < PATIENCE, "never {what}");
        thread::sleep(Duration::from_millis(5_u64));
    }
}

/// Verifies: [DESIGN] RULES.md D1429, D3642. A member of a group of one,
/// its files on a disk that refuses as STORAGE.MAX_BYTES refuses a write,
/// is turned by its node's jobs, given what makes it again from its files.
/// It serves. With the disk refusing, a writer's claim cannot be written to
/// its journal, so its driver halts, and it serves nothing while the
/// refusal stands, each try to start it again refused too. Once there is
/// room it is started again in place, serves, and takes a writer's claim
/// and syncs it. Regression test (R-TEST-7). A log service member's job
/// had nothing to start its driver again, so one that halted of I/O or of
/// a limit on resources never served again until its node was started
/// again.
#[test]
fn a_member_halted_by_its_storage_limit_serves_again_once_it_has_room() {
    let disk = Arc::new(FullDisk::capped());
    let fs: Arc<dyn FileSystem> = disk.clone();
    let files = MemberFiles {
        fs: Arc::clone(&fs),
        dir: PathBuf::from("/log/g1"),
        members: (configuration(&[ReplicaId(1)]), ReplicaId(1)),
        new: true,
        base: Lsn(0),
        retain_bytes: 0,
    };
    let joined = Joined {
        transport: Arc::new(Alone),
        inbox: Arc::default(),
        ticker: Arc::new(Ticks::every(TICK)),
        wait: Arc::new(Blocking { most: TICK }),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::clone(&fs), PathBuf::from("/log/g1/transfer"))),
    };
    let member = LogMember::open(1, &files, joined).unwrap();
    let jobs = Database::new();
    jobs.set_job_policy(JobPolicy::Automatic).unwrap();
    let relay: Arc<dyn Standby> = Arc::<Relay>::clone(member.relay());
    let job = DriverJob::restarting_over(&jobs, member.driver(), (TICK, relay), LogMember::remaking(&files)).unwrap();
    jobs.request_job(job, Duration::ZERO);
    until("serving", &|| member.status().serving);

    disk.fill(true);
    let refused = member.handle(&Request::Claim { group: 1, nonce: 7, address: "c1:7400".into(), link: String::new() }, false);
    until("halted", &|| member.driver().failed().is_some());
    thread::sleep(TICK * 50_u32);
    assert!(!member.status().serving, "serving nothing while refused, after {refused:?}");

    disk.fill(false);
    until("serving again", &|| member.status().serving);
    let claimed = member.handle(&Request::Claim { group: 1, nonce: 8, address: "c2:7400".into(), link: String::new() }, false);
    let Answer::Claimed { view, at } = claimed else { panic!("{claimed:?}") };
    assert_eq!(member.handle(&Request::Sync { group: 1, through: at, view }, true), Answer::Synced(at));
    member.driver().settle(SqlError::new(Code::Api, "[TOOL] the test ends"));
}
