//! The memory limit a database's budgets follow while it runs (RULES.md
//! D2960 to D2963). A program gives the limit's source, here a limit the
//! test sets (`GivenLimit`) in place of a container's, so a raised or
//! lowered limit is tested where no control group can be changed.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use turborel::catalog::TableDesc;
use turborel::db::{Database, OpenOptions, Standby};
use turborel::diagnostics::{Event, Level};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::engine::rows::{RowStore, TableOptions};
use turborel::error::{Code, Result, SqlError};
use turborel::log::MemoryLog;
use turborel::memory::{GivenLimit, Host, LimitSource, SOURCE_CONTAINER, SOURCE_MEMORY, SOURCE_NONE, SOURCE_PROGRAM, SOURCE_SETTING};
use turborel::storage::{StorageEngine, TableStorage};
use turborel::value::{Decimal, Value};

use crate::common::{Kept, Scratch, fetched, os};
use crate::following::{Given, give, last, primary};

const MIB: usize = 1 << 20;
const GIB: usize = 1 << 30;
/// The longest a test waits for the job to take a change it takes within
/// seconds. The bound only turns a hang into a failure (R-TEST-5).
const PATIENCE: Duration = Duration::from_secs(60);
/// The threads running statements while the limit changes.
const LOAD_THREADS: usize = 4;
/// The rounds of statements each runs.
const LOAD_ROUNDS: usize = 30;
/// The times the limit falls and rises meanwhile.
const FLIPS: usize = 12;

fn bytes(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap(), 0))
}

/// A database in memory following `limit`, given in bytes, and the limit.
fn following(limit: usize) -> (Database, Arc<GivenLimit>) {
    let db = Database::new();
    let given = Arc::new(GivenLimit::new(Some(limit)));
    db.follow_memory(given.clone()).unwrap();
    (db, given)
}

/// A table A.T of `rows` rows of 100 characters each, made by doubling.
fn filled(db: &Database, rows: u32) {
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, FILL CHAR(100))").unwrap();
    let s = db.session("A");
    s.run(&format!("INSERT INTO T VALUES (1, '{}')", "p".repeat(100))).unwrap();
    let mut held: u32 = 1;
    while held < rows {
        s.run(&format!("INSERT INTO T SELECT K + {held}, FILL FROM T")).unwrap();
        held = held.saturating_mul(2);
    }
    s.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D2960, D2961, D2963, D3701. Under a limit
/// the defaults of MEMORY.BUDGET_BYTES and STORAGE.POOL_BYTES are three
/// quarters of it and a third of that, of STORAGE.CACHE_BYTES a sixth
/// of the budget, of MEMORY.WORK_BYTES a sixteenth, and of
/// STORAGE.SYSTEM_CACHE_BYTES what the budget leaves of the limit, shown
/// as the settings' defaults.
/// A pool set past half the budget is held to half. MEMORY.LIMIT_BYTES set
/// stands over the source, and put back to its default the source is read
/// again. A source with no limit leaves the built-in defaults and a value
/// set as it is, and a database following none shows NONE.
#[test]
fn what_follows_a_limit_is_sized_of_it() {
    let (db, given) = following(256 * MIB);
    let shown = db.memory_followed().unwrap();
    assert_eq!((shown.followed.limit, shown.followed.source), (Some(256 * MIB), SOURCE_PROGRAM));
    assert_eq!((shown.budget, shown.pool), (192 * MIB, 64 * MIB));
    assert_eq!(db.setting("MEMORY.BUDGET_BYTES").unwrap().to_string(), (192 * MIB).to_string(), "the default followed");
    assert_eq!(db.setting("STORAGE.POOL_BYTES").unwrap().to_string(), (64 * MIB).to_string());
    assert_eq!(db.setting("STORAGE.CACHE_BYTES").unwrap().to_string(), (32 * MIB).to_string());
    assert_eq!(db.setting("MEMORY.WORK_BYTES").unwrap().to_string(), (12 * MIB).to_string());
    assert_eq!(db.setting("STORAGE.SYSTEM_CACHE_BYTES").unwrap().to_string(), (64 * MIB).to_string());
    db.set_setting("STORAGE.POOL_BYTES", &bytes(200 * MIB)).unwrap();
    assert_eq!(db.memory_followed().unwrap().pool, 96 * MIB, "half the budget");
    db.set_setting("MEMORY.LIMIT_BYTES", &bytes(64 * MIB)).unwrap();
    let shown = db.memory_followed().unwrap();
    assert_eq!(
        (shown.followed.limit, shown.followed.source, shown.budget, shown.pool),
        (Some(64 * MIB), SOURCE_SETTING, 48 * MIB, 24 * MIB)
    );
    db.reset_setting("MEMORY.LIMIT_BYTES").unwrap();
    assert_eq!(db.memory_followed().unwrap().followed.limit, Some(256 * MIB), "the source's again");
    given.set(None);
    let shown = db.reread_memory().unwrap();
    assert_eq!((shown.followed.limit, shown.followed.source, shown.budget, shown.pool), (None, SOURCE_PROGRAM, 1024 * MIB, 200 * MIB));
    assert_eq!(db.setting("MEMORY.WORK_BYTES").unwrap().to_string(), (256 * MIB).to_string(), "the built-in default");
    let shown = Database::new().memory_followed().unwrap();
    assert_eq!((shown.followed.limit, shown.followed.source, shown.budget, shown.pool), (None, SOURCE_NONE, 1024 * MIB, 128 * MIB));
}

/// A source of two bounds, a container's of `container` bytes and a
/// machine's memory of `memory`, telling the least as `Machine` does.
struct Bounded {
    container: usize,
    memory: usize,
}

impl LimitSource for Bounded {
    fn limit(&self) -> Result<Option<usize>> {
        Ok(Some(self.container.min(self.memory)))
    }
    fn bound(&self) -> Result<(Option<usize>, &'static str)> {
        let kind = if self.container <= self.memory { SOURCE_CONTAINER } else { SOURCE_MEMORY };
        Ok((self.limit()?, kind))
    }
}

/// Verifies: [DESIGN] RULES.md D2963, D3700. A source of several bounds
/// is shown as the one that bounds it now, the machine's memory under a
/// larger container, as a virtual machine's is, and the container under
/// a larger machine.
#[test]
fn a_limit_is_shown_as_what_bounds_it() {
    let db = Database::new();
    db.follow_memory(Arc::new(Bounded { container: 8 * GIB, memory: GIB })).unwrap();
    let shown = db.memory_followed().unwrap();
    assert_eq!((shown.followed.limit, shown.followed.source, shown.pool), (Some(GIB), SOURCE_MEMORY, 256 * MIB));
    db.follow_memory(Arc::new(Bounded { container: 512 * MIB, memory: 8 * GIB })).unwrap();
    let shown = db.memory_followed().unwrap();
    assert_eq!((shown.followed.limit, shown.followed.source, shown.pool), (Some(512 * MIB), SOURCE_CONTAINER, 128 * MIB));
}

/// Verifies: [DESIGN] RULES.md D2960, D2961, D2521. A limit raised while
/// the database runs is read again by the job `turborel-memory` within
/// seconds, with nothing asked of it, and the buffer pool made grows in
/// place to its share of the new budget. The job's run is counted once it
/// ends (RULES.md D3325). Regression test (R-TEST-7). The count was read as
/// soon as the pool had grown, before the run that grew it ended.
#[test]
fn a_raised_limit_grows_the_pool_within_seconds() {
    let (db, given) = following(64 * MIB);
    filled(&db, 1);
    assert!((16 * MIB..17 * MIB).contains(&db.memory().unwrap().1), "a pool of 16 MiB");
    given.set(Some(1024 * MIB));
    let began = Instant::now();
    while db.memory().unwrap().1 < 256 * MIB && began.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(db.memory().unwrap().1 >= 256 * MIB, "the pool grown: {:?}", db.memory_followed());
    assert_eq!(db.memory().unwrap().0, 768 * MIB);
    // A run is counted once it ends, after what it did shows (RULES.md D3325).
    let ran = || db.jobs().iter().any(|j| j.label == "turborel-memory" && j.runs > 0);
    while !ran() && began.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ran(), "the job's run counted");
}

/// Verifies: [DESIGN] RULES.md D2961, D2962, D3480. While sessions sort,
/// spilling, and insert on threads of their own, the limit falls and rises
/// again and again, and every statement finishes. Once they end, the
/// budget and the pool are those of the last limit, what is reserved fits
/// the budget, no grace is held, and memory was given back. Regression
/// test (R-TEST-7). Now and then a sort was refused its spill area, as the
/// budget fell before the pool of the higher limit had shrunk.
#[test]
fn a_limit_changed_under_load_fails_no_statement() {
    let scratch = Scratch::new("memory-limit-load");
    let db = Database::new();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    let given = Arc::new(GivenLimit::new(Some(512 * MIB)));
    db.follow_memory(given.clone()).unwrap();
    filled(&db, 1024);
    let failures: Mutex<Vec<SqlError>> = Mutex::default();
    std::thread::scope(|threads| {
        for t in 0..LOAD_THREADS {
            let (db, failures) = (&db, &failures);
            threads.spawn(move || {
                if let Err(e) = load(db, t) {
                    failures.lock().unwrap().push(e);
                }
            });
        }
        for flip in 0..FLIPS {
            given.set(Some(if flip % 2 == 0 { 16 * MIB } else { 512 * MIB }));
            db.reread_memory().unwrap();
            std::thread::yield_now();
        }
        given.set(Some(16 * MIB));
        db.reread_memory().unwrap();
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    let shown = db.reread_memory().unwrap();
    assert_eq!((shown.budget, shown.pool, shown.grace), (12 * MIB, 4 * MIB, 0));
    assert!(shown.reserved <= shown.budget, "{shown:?}");
    assert!(given.given_back() > 0);
    db.close().unwrap();
}

/// The statements of load thread `t`, each round a sort that spills past a
/// work area of 64 KiB, and a row inserted, committed.
fn load(db: &Database, t: usize) -> Result<()> {
    let s = db.session("A");
    s.run("SET MEMORY.WORK_BYTES = 65536")?;
    for round in 0..LOAD_ROUNDS {
        let sorted = fetched(&s, "SELECT K, FILL FROM T ORDER BY FILL DESC, K")?;
        if sorted < 1024 {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] a sort gave {sorted} rows")));
        }
        s.run(&format!("INSERT INTO T VALUES ({}, 'load')", 10_000 + t * LOAD_ROUNDS + round))?;
        s.commit()?;
    }
    Ok(())
}

/// A plug-in engine that keeps the budget it is given where the test
/// reaches it, so a test reserves of it as a plug-in's cache would.
struct Holder {
    rows: RowStore,
    host: Arc<Mutex<Option<Host>>>,
}

impl StorageEngine for Holder {
    fn name(&self) -> &'static str {
        "holder"
    }
    fn attach(&self, host: &Host) -> Result<()> {
        self.rows.attach(host)?;
        *self.host.lock().unwrap() = Some(host.clone());
        Ok(())
    }
    fn create_table(&self, desc: &TableDesc) -> Result<Box<dyn TableStorage>> {
        self.rows.create_table(desc)
    }
}

/// The insert that doubles A.T, growing the file in memory that keeps it,
/// whose bytes are reserved of the budget.
const DOUBLED: &str = "INSERT INTO T SELECT K + 100000, FILL FROM T";

/// Verifies: [DESIGN] RULES.md D2962. A limit that falls below what is
/// reserved keeps the budget's limit before as a grace for the transactions
/// open then. A statement of one, growing the file that keeps its table in
/// memory, reserves its bytes under the grace and finishes. Once that
/// transaction has ended the grace ends, and the same insert in the next
/// is refused (SQLCODE -918), as the lower limit holds, until what was
/// reserved is given back.
#[test]
fn a_transaction_under_way_keeps_the_memory_it_had() {
    let host = Arc::new(Mutex::new(None));
    let db = Database::new();
    db.register_engine(Box::new(Holder { rows: RowStore::in_memory(TableOptions::default()), host: Arc::clone(&host) })).unwrap();
    let given = Arc::new(GivenLimit::new(Some(64 * MIB)));
    db.follow_memory(given.clone()).unwrap();
    filled(&db, 1024);
    let budget = Arc::clone(&host.lock().unwrap().as_ref().unwrap().memory);
    let cache = budget.reserve(28 * MIB, "a cache").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (0, 'open')").unwrap();
    given.set(Some(32 * MIB));
    let shown = db.reread_memory().unwrap();
    assert_eq!((shown.budget, shown.grace), (24 * MIB, 48 * MIB));
    assert!(shown.reserved > shown.budget, "{shown:?}");
    s.run(DOUBLED).unwrap();
    s.run(DOUBLED).unwrap();
    s.commit().unwrap();
    assert_eq!(db.reread_memory().unwrap().grace, 0, "ended with the transactions open then");
    assert_eq!(s.run(DOUBLED).err().map(|e| e.code), Some(Code::Resources), "the lower limit holds");
    s.rollback().unwrap();
    drop(cache);
    s.run(DOUBLED).unwrap();
    s.commit().unwrap();
}

/// A source whose limit cannot be read, as a container's off Linux.
struct Unread;

impl LimitSource for Unread {
    fn limit(&self) -> Result<Option<usize>> {
        Err(SqlError::new(Code::Unsupported, "[DESIGN] no limit can be read here"))
    }
    fn kind(&self) -> &'static str {
        SOURCE_CONTAINER
    }
}

/// Verifies: [DESIGN] RULES.md D2960, D2963. A source whose limit cannot
/// be read is followed as no limit, the budgets keeping their settings,
/// and why is shown and told once to the diagnostics, a warning.
/// MEMORY.LIMIT_BYTES set gives a limit in its place, told as information.
#[test]
fn a_limit_not_read_is_told_and_followed_as_none() {
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.follow_memory(Arc::new(Unread)).unwrap();
    db.reread_memory().unwrap();
    let shown = db.memory_followed().unwrap();
    assert_eq!((shown.followed.limit, shown.followed.source, shown.budget), (None, SOURCE_CONTAINER, 1024 * MIB));
    assert!(shown.followed.refused.as_deref().is_some_and(|why| why.contains("no limit can be read")), "{shown:?}");
    db.set_setting("MEMORY.LIMIT_BYTES", &bytes(8 * MIB)).unwrap();
    assert_eq!(told(&kept), [(Level::Warning, None, true), (Level::Info, Some(8 << 20_u32), false)]);
    assert_eq!(db.memory_followed().unwrap().budget, 6 * MIB);
}

/// Runs `set` with the job's work done just before it follows the limit,
/// after the setting changed, as the job `turborel-memory` may run then.
/// It gives what that work saw the database follow.
fn job_between(db: &Database, set: impl FnOnce()) -> turborel::memory::MemoryShown {
    let (job, seen) = (db.clone(), Arc::new(Mutex::new(None)));
    let saw = Arc::clone(&seen);
    turborel::db::memory_hook::before_following(Box::new(move || *saw.lock().unwrap() = Some(job.reread_memory().unwrap())));
    set();
    seen.lock().unwrap().take().expect("the job's work ran")
}

/// Verifies: [DESIGN] RULES.md D3323. The job's work, run after
/// MEMORY.LIMIT_BYTES is set and before the settings are applied, leaves
/// the change to what set it, which follows it and tells it once, as
/// information, before it returns, the budget sized of it. Put back to its
/// default, the setting is left alike, and the source refused is told
/// again, a warning. Regression test (R-TEST-7). The job took the change
/// and told it on its own thread, so the set returned, now and then,
/// before the change was told (`a_limit_not_read_is_told_and_followed_as_none`).
#[test]
fn a_change_of_the_limit_setting_is_followed_by_what_set_it() {
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.follow_memory(Arc::new(Unread)).unwrap();
    let seen = job_between(&db, || db.set_setting("MEMORY.LIMIT_BYTES", &bytes(8 * MIB)).unwrap());
    assert_eq!((seen.followed.limit, seen.followed.source), (None, SOURCE_CONTAINER), "left to the set");
    assert_eq!(told(&kept), [(Level::Warning, None, true), (Level::Info, Some(8 << 20_u32), false)]);
    assert_eq!(db.memory_followed().unwrap().budget, 6 * MIB);
    let seen = job_between(&db, || db.reset_setting("MEMORY.LIMIT_BYTES").unwrap());
    assert_eq!((seen.followed.limit, seen.followed.source), (Some(8 * MIB), SOURCE_SETTING), "left to the reset");
    assert_eq!(told(&kept), [(Level::Warning, None, true)], "told once since the set");
    assert_eq!(db.memory_followed().unwrap().followed.source, SOURCE_CONTAINER);
}

/// Verifies: [DESIGN] RULES.md D3324. The job's work claims a fall of the
/// limit and is held there, its change not yet applied. A reread on
/// another thread, finding the limit followed, waits until the change is
/// applied, and shows the budget and grace of the new limit. Regression
/// test (R-TEST-7). It returned at once with the budget of the old limit.
#[test]
fn a_reread_waits_for_a_change_another_thread_claimed() {
    // The job runs only when asked, so the test's own threads claim.
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    let given = Arc::new(GivenLimit::new(Some(64 * MIB)));
    db.follow_memory(given.clone()).unwrap();
    given.set(Some(32 * MIB));
    let (paused, held) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    let (tell, go) = (paused.0, held.1);
    let job = db.clone();
    let claimer = std::thread::spawn(move || {
        turborel::db::memory_hook::once_claimed(Box::new(move || {
            tell.send(()).unwrap();
            go.recv().unwrap();
        }));
        job.reread_memory().unwrap()
    });
    paused.1.recv_timeout(PATIENCE).expect("the change claimed");
    let reader = db.clone();
    let read = std::thread::spawn(move || reader.reread_memory().unwrap());
    // Time for a reread that does not wait to return before the change.
    std::thread::sleep(Duration::from_millis(50));
    held.0.send(()).unwrap();
    let shown = read.join().unwrap();
    assert_eq!((shown.followed.limit, shown.budget), (Some(32 * MIB), 24 * MIB), "{shown:?}");
    assert_eq!(claimer.join().unwrap().budget, 24 * MIB);
}

/// Verifies: [DESIGN] RULES.md D2962, D3326. A fall with no transaction
/// open holds no grace, with no job to end one. A fall with one open holds
/// the limit just before it, and a fall after with none open ends that
/// grace. Regression test (R-TEST-7). The first limit followed, a fall from
/// none, held 1 GiB until the job next ran, and a fall before then kept it
/// as the grace.
#[test]
fn a_fall_with_no_transaction_open_holds_no_grace() {
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    let given = Arc::new(GivenLimit::new(Some(64 * MIB)));
    db.follow_memory(given.clone()).unwrap();
    assert_eq!(db.memory_followed().unwrap().grace, 0, "nothing open as it fell");
    filled(&db, 1);
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (0, 'open')").unwrap();
    given.set(Some(32 * MIB));
    assert_eq!(db.reread_memory().unwrap().grace, 48 * MIB);
    s.commit().unwrap();
    given.set(Some(16 * MIB));
    assert_eq!(db.reread_memory().unwrap().grace, 0, "the open one ended");
}

/// Verifies: [DESIGN] RULES.md D2962, D3480. A limit falls from 512 MiB
/// to 16 MiB with no transaction open, so no grace is kept for one. As the
/// settings are applied, the budget sized and the pool of 48 MiB not yet
/// shrunk, a spill area of 64 KiB is reserved as a statement begun then
/// reserves one, and it is granted. Once applied, the budget and the pool
/// are the new limit's, no grace is held, and what is reserved fits. The
/// limit raised again, MEMORY.BUDGET_BYTES set to 16 MiB lowers the budget
/// with no grace at all, and a spill area reserved as it is applied is
/// granted too. Regression test (R-TEST-7). The budget took its lower
/// limit before the pool had shrunk, so a statement begun in between was
/// refused its spill area (SQLCODE -918) under load.
#[test]
fn a_spill_area_reserved_as_the_budget_falls_is_granted() {
    let scratch = Scratch::new("memory-limit-fall");
    let db = Database::new();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    let given = Arc::new(GivenLimit::new(Some(512 * MIB)));
    db.follow_memory(given.clone()).unwrap();
    filled(&db, 1);
    assert!(db.memory_followed().unwrap().reserved >= 48 * MIB, "the pool of the higher limit");
    let spill_area = |set: &dyn Fn()| {
        let (budget, granted) = (db.memory_budget().unwrap(), Arc::new(Mutex::new(None)));
        let saw = Arc::clone(&granted);
        turborel::db::memory_hook::before_pools(Box::new(move || {
            *saw.lock().unwrap() = Some(budget.reserve(65536, "a spill area").map(|r| r.bytes()).map_err(|e| e.msg));
        }));
        set();
        let taken = granted.lock().unwrap().take();
        taken.expect("the hook ran")
    };
    let fall = || {
        given.set(Some(16 * MIB));
        db.reread_memory().unwrap();
    };
    assert_eq!(spill_area(&fall), Ok(65536), "as the limit fell");
    let shown = db.memory_followed().unwrap();
    assert_eq!((shown.budget, shown.pool, shown.grace), (12 * MIB, 4 * MIB, 0));
    assert!(shown.reserved <= shown.budget, "{shown:?}");
    given.set(Some(512 * MIB));
    assert_eq!(db.reread_memory().unwrap().pool, 128 * MIB);
    let lowered = || db.set_setting("MEMORY.BUDGET_BYTES", &bytes(16 * MIB)).unwrap();
    assert_eq!(spill_area(&lowered), Ok(65536), "as the budget set fell");
    let shown = db.memory_followed().unwrap();
    assert_eq!((shown.budget, shown.pool, shown.grace), (16 * MIB, 8 * MIB, 0));
    assert!(shown.reserved <= shown.budget, "{shown:?}");
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D3324. A program's source is followed on
/// one thread, held through a hook once it has claimed the change. A
/// setting set on another thread applies the settings, finds the limit
/// followed, and waits until the change is applied rather than sizing the
/// budget of the settings before it. Once both return, the budget is the
/// new limit's, and a fall after sizes it again. Regression test
/// (R-TEST-7). The set returned at once, and could put back the budget of
/// no limit after the claimer had sized it.
#[test]
fn a_set_waits_for_a_change_another_thread_claimed() {
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    let given = Arc::new(GivenLimit::new(Some(64 * MIB)));
    let (paused, held) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    let (tell, go, source, job) = (paused.0, held.1, given.clone(), db.clone());
    let claimer = std::thread::spawn(move || {
        turborel::db::memory_hook::once_claimed(Box::new(move || {
            tell.send(()).unwrap();
            go.recv().unwrap();
        }));
        job.follow_memory(source).unwrap();
    });
    paused.1.recv_timeout(PATIENCE).expect("the change claimed");
    let setter = db.clone();
    let set = std::thread::spawn(move || setter.set_setting("MEMORY.WORK_BYTES", &bytes(65536)).unwrap());
    // Time for a set that does not wait to return while the claim is held.
    std::thread::sleep(Duration::from_millis(50));
    let early = set.is_finished();
    held.0.send(()).unwrap();
    set.join().unwrap();
    claimer.join().unwrap();
    assert!(!early, "the set waited for the claim");
    assert_eq!(db.memory_followed().unwrap().budget, 48 * MIB);
    given.set(Some(32 * MIB));
    assert_eq!(db.reread_memory().unwrap().budget, 24 * MIB);
}

/// Verifies: [DESIGN] RULES.md D2961, D3460, D57. A database following a
/// group's log follows a limit of 16 GiB given after it opened, as a
/// server follows its container's, its budget 12 GiB and its pool 1.5 GiB.
/// Deposed and opened again in place, as a program made a group in place
/// is, it keeps those shares, and nothing reserved passes its budget.
/// Regression test (R-TEST-7). The state made again from its first opening
/// took the built-in defaults, a budget of 1 GiB, while the budget still
/// followed the limit and so set them no more. The pool before, past that
/// budget, refused the new one (SQLCODE -918) on a machine of more memory.
#[test]
fn a_database_opened_again_in_place_keeps_the_limits_shares() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    drop(primary(&log));
    let db = Database::new();
    db.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    give(&db, &log, holds, last(&log));
    db.follow_memory(Arc::new(GivenLimit::new(Some(16 * GIB)))).unwrap();
    let shares = |db: &Database| {
        let shown = db.memory_followed().unwrap();
        assert!(shown.reserved <= shown.budget, "{} reserved of {}", shown.reserved, shown.budget);
        (shown.budget, shown.pool)
    };
    assert_eq!(shares(&db), (12 * GIB, 4 * GIB), "followed");
    db.depose().unwrap();
    db.reopen().unwrap();
    assert_eq!(shares(&db), (12 * GIB, 4 * GIB), "opened again in place");
    assert_eq!(db.setting("MEMORY.BUDGET_BYTES").unwrap().to_string(), (12 * GIB).to_string(), "the default followed");
}

/// Verifies: [DESIGN] RULES.md D2961, D3912, D3913. A database given
/// STORAGE.POOL_BYTES and a limit before it opens, MEMORY.LIMIT_BYTES or a
/// source as a server gives its machine's, and no budget, sizes its
/// budget of the limit before its data file's pool is reserved, made and
/// opened again from its files. A pool of half the budget opens whole,
/// and one past half is held to half, as the limit followed is told.
/// Regression test (R-TEST-7). The pool was reserved of the built-in
/// budget of 1 GiB, the limit followed only after, so the pool refused to
/// open (SQLCODE -918).
#[test]
fn a_pool_given_before_opening_is_sized_of_the_limit_given() {
    const LIMIT: usize = 134_975_025_152;
    let budget = (LIMIT >> 2_u32) * 3;
    let half = budget >> 1_u32;
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    for (k, pool) in [half, half + GIB].into_iter().enumerate() {
        for (opening, source) in [SOURCE_SETTING, SOURCE_SETTING, SOURCE_PROGRAM, SOURCE_PROGRAM].into_iter().enumerate() {
            let dir = format!("/db{k}{}", opening >> 1_u32);
            let (db, kept) = (Database::new(), Kept::default());
            db.set_diagnostics(Box::new(kept.clone())).unwrap();
            db.set_setting("STORAGE.POOL_BYTES", &bytes(pool)).unwrap();
            if source == SOURCE_SETTING {
                db.set_setting("MEMORY.LIMIT_BYTES", &bytes(LIMIT)).unwrap();
            } else {
                db.follow_memory_on_opening(Arc::new(GivenLimit::new(Some(LIMIT)))).unwrap();
            }
            db.open_files(&fs, Path::new(&dir), &OpenOptions::default()).unwrap();
            let shown = db.memory_followed().unwrap();
            assert_eq!((shown.followed.source, shown.budget, shown.pool), (source, budget, half), "{pool} {opening}");
            let pools: Vec<_> =
                kept.events().into_iter().filter_map(|e| if let Event::MemoryLimit { pool, .. } = e { Some(pool) } else { None }).collect();
            assert_eq!(pools.last().copied(), Some(u64::try_from(half).unwrap()), "told");
            db.close().unwrap();
        }
    }
}

/// The memory limits `kept` was told, each with its level, its limit, and
/// whether it says why it could not be read.
fn told(kept: &Kept) -> Vec<(Level, Option<u64>, bool)> {
    kept.events()
        .into_iter()
        .filter_map(|e| {
            let level = e.level();
            let Event::MemoryLimit { limit, refused, .. } = e else { return None };
            Some((level, limit, refused.is_some()))
        })
        .collect()
}
