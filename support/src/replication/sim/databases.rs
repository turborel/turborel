//! Real databases in the simulator (RULES.md D57). Each replica keeps a
//! Turborel `Database` in a file system in memory, kept across its
//! crashes. Its log is its driver's (`GroupLogs`). Opened to follow
//! (`Database::open_following`), it recovers from its last checkpoint
//! alone, and its driver delivers it the committed records after. It is
//! promoted when its replica serves, and deposed and opened again in place
//! when it stops. It is lost in a crash, and opened again from its files.
//!
//! The primary's database takes SQL at random, and its transactions span
//! moments. So a backup is given records that end inside transactions, a
//! view change leaves some open, and a commit waits on the group. The
//! databases take checkpoints at random, and a user's limits, how it
//! signs in and its default role are set at random. The primary's database
//! is asked reconfigurations
//! (`Database::reconfigure`), and hand-overs of the primacy
//! (`databases/handing.rs`). At the end every backup must
//! hold the primary's rows and catalog, and every database whose replica
//! left the group must be retired.

use std::path::Path;
use std::sync::{Arc, Mutex};

use turborel::db::{Database, OpenOptions, Session, SignIn, Standby, UserLimits};
use turborel::disk::io::FileSystem;
use turborel::error::{Code, SqlState};
use turborel::log::Lsn;
use turborel::value::Value;
use turborel_replication::{Driver, GroupLogs, PageDifferences, StateTransfer};

mod actions;
mod appends;
mod handing;
mod reads;
mod report;
mod settled;
mod spreading;

pub use appends::{AppendsReport, simulate_appends};
pub use report::DatabaseReport;

use actions::{Action, pick};
use settled::held;

use super::super::group::Make;
use super::{Host, Plan, Plug, Rng, Runner, Violation, serving_primary};
use crate::database::{number, rows};
use crate::full::FullDisk;
use crate::volatile::VolatileFileSystem;

/// The users whose sessions a database's contents are read through.
const READERS: [&str; 1] = ["APP"];
/// The role LIMITED makes, and sets as its default role at random, or
/// none (RULES.md D2602).
const DEFAULTED: &str = "DEFAULTED";
/// The user whose limits the primary's database sets at random.
const LIMITED: &str = "LIMITED";
/// The directory of each replica's database.
const DIR: &str = "/db";
/// The schema the primary's database defines first.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V INTEGER)";
/// Per mille, at each moment, that a database up takes a checkpoint.
const CHECKPOINTS: u32 = 10;
/// Per mille, at each moment, that a reader begins on a backup's
/// database, holding its snapshot a while.
const READS: u32 = 20;
/// The most moments a reader on a backup holds its snapshot.
const READ_MOMENTS: u64 = 60;
/// Each replica's file system, kept across its crashes, its database while
/// it is up, and its serving session with a transaction open, with the view
/// it was opened in. It is a handle, shared with the run's ground.
#[derive(Default, Clone)]
pub struct Files(Arc<Mutex<Kept>>);

/// What `Files` keeps.
#[derive(Default)]
struct Kept {
    /// Each replica's file system, which loses what was not synced when
    /// the replica crashes.
    systems: Vec<Arc<VolatileFileSystem>>,
    /// Each replica's file system as its database sees it, which fills.
    disks: Vec<Arc<FullDisk>>,
    databases: Vec<Option<Database>>,
    open: Vec<Option<(Session, u64)>>,
    /// A reader on each backup's database, holding its snapshot until a
    /// moment.
    readers: Vec<Option<(Session, u64)>>,
    /// Databases opened again after a crash.
    opened: u64,
    /// Of those, the databases that awaited their group's state, their
    /// journal lost (RULES.md D3806).
    awaited: u64,
    /// Transactions open as their database stopped serving or crashed.
    interrupted: u64,
    /// \[EXTENSION\] Whether plug-ins serve the replicas, so a driver's
    /// failure stops its node, and the count of nodes so stopped.
    plugged: (bool, u64),
    /// \[EXTENSION\] The spreading of reads, if the plan spreads them.
    spreading: Option<Arc<spreading::Spreading>>,
}

impl Files {
    /// What it keeps, locked.
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0.lock().unwrap()
    }

    /// Replica `index`'s database, while it is up.
    fn database(&self, index: usize) -> Option<Database> {
        self.kept().databases.get(index).cloned().flatten()
    }

    /// Replica `index`'s session open, taken.
    fn take_open(&self, index: usize) -> Option<(Session, u64)> {
        self.kept().open.get_mut(index).and_then(Option::take)
    }

    /// Keeps `session` as replica `index`'s open, of `view`, while its
    /// database is up.
    fn keep_open(&self, index: usize, session: Session, view: u64) {
        let mut kept = self.kept();
        if kept.databases[index].is_some() {
            kept.open[index] = Some((session, view));
        }
    }
}

impl Host for Files {
    fn open(&mut self, index: usize, driver: &Arc<Driver>) -> Result<(Arc<dyn Standby>, Lsn), Violation> {
        let fs: Arc<dyn FileSystem> = {
            let mut kept = self.kept();
            kept.opened += u64::from(kept.systems.len() > index);
            kept.grown(index);
            let disk: Arc<FullDisk> = Arc::clone(&kept.disks[index]);
            disk
        };
        let db = Database::new();
        let holds = open_following(&db, &fs, driver).map_err(|e| format!("replica {}: its database did not open: {e}", index + 1))?;
        self.kept().awaited += u64::from(Standby::awaits_state(&db));
        if let Some(spreading) = self.kept().spreading.clone() {
            db.set_spreader(Some(Arc::new(spreading.of(Arc::downgrade(&self.0), index)))).map_err(|e| e.to_string())?;
        }
        if self.kept().plugged.0 {
            let (files, stopping) = (self.clone(), db.clone());
            driver.on_halt(Arc::new(move |why| {
                files.kept().plugged.1 += u64::from(stopping.stop_node(&why.msg).is_ok());
            }));
        }
        self.kept().databases[index] = Some(db.clone());
        Ok((Arc::new(db), holds))
    }

    /// Its database and sessions are lost, and its files are as the syncs
    /// left them.
    fn crashed(&mut self, index: usize) {
        let mut kept = self.kept();
        kept.databases[index] = None;
        kept.readers[index] = None;
        if kept.open[index].take().is_some() {
            kept.interrupted += 1;
        }
        kept.systems[index].crash().unwrap();
    }

    fn transfer(&mut self, index: usize) -> Arc<dyn StateTransfer> {
        let mut kept = self.kept();
        kept.grown(index);
        let disk: Arc<FullDisk> = Arc::clone(&kept.disks[index]);
        Arc::new(PageDifferences::new(disk, Path::new(DIR)))
    }

    fn filled(&mut self, index: usize, full: bool) {
        let mut kept = self.kept();
        kept.grown(index);
        kept.disks[index].fill(full);
    }

    /// A read is refused as by a removed member (SQLSTATE TBR04).
    fn refuses(&self, index: usize) -> Option<bool> {
        let refused = self.database(index)?.session("APP").open_cursor("SELECT COUNT(*) FROM T").err();
        Some(refused.is_some_and(|e| e.sqlstate() == SqlState::REMOVED))
    }
}

impl Kept {
    /// Grown to hold replica `index`.
    fn grown(&mut self, index: usize) {
        while self.systems.len() <= index {
            let system = Arc::new(VolatileFileSystem::new());
            let seen: Arc<dyn FileSystem> = system.clone();
            self.disks.push(Arc::new(FullDisk::over(seen)));
            self.systems.push(system);
            self.databases.push(None);
            self.open.push(None);
            self.readers.push(None);
        }
    }
}

/// A group of replicas, each with a real database, in a world.
pub struct Replicas {
    runner: Runner<Files>,
    rng: Rng,
    /// The next key the primary's database inserts.
    next: u64,
    report: DatabaseReport,
}

impl Replicas {
    /// A group of `plan` from `seed`, each replica made by `make`, each
    /// database new.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn new(seed: u64, plan: &Plan, make: &Make) -> Result<Replicas, Violation> {
        Replicas::plugged(seed, plan, make, None)
    }

    /// A group as `new` makes one, its parts served by `plug`'s plug-ins.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn plugged(seed: u64, plan: &Plan, make: &Make, plug: Option<Arc<Plug>>) -> Result<Replicas, Violation> {
        let files = Files::default();
        files.kept().plugged.0 = plug.is_some();
        files.kept().spreading = (plan.spread > 0).then(Arc::default);
        let runner = Runner::plugged(seed, *plan, (make, files), plug)?;
        Ok(Replicas { runner, rng: Rng::new(seed.rotate_left(32)), next: 0, report: DatabaseReport::default() })
    }

    /// Runs the plan's moments. At each the group moves on, and the
    /// primary's database perhaps acts. A database perhaps takes a
    /// checkpoint. Readers whose time came end, and a reader perhaps begins
    /// on a backup's database.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn run(&mut self) -> Result<(), Violation> {
        while !self.runner.world().over() {
            self.moments(1)?;
            let now = self.runner.world().now();
            if self.runner.plan.appending(now) && self.rng.chance(self.runner.plan.append) {
                self.act()?;
            }
            if self.runner.plan.appending(now) && self.rng.chance(CHECKPOINTS) {
                self.checkpoint();
            }
            self.end_reads(now);
            if self.runner.plan.appending(now) && self.rng.chance(READS) {
                self.read()?;
            }
            if self.runner.plan.appending(now) && self.rng.chance(self.runner.plan.spread) {
                self.spread_read()?;
            }
            if !self.runner.world().calm() && self.rng.chance(self.runner.plan.faults.reconfigure) {
                self.reconfigure()?;
            }
            if !self.runner.world().calm() && self.rng.chance(self.runner.plan.faults.hand_over) {
                self.hand_over()?;
            }
        }
        Ok(())
    }

    /// The primary's database is asked a reconfiguration, if one serves,
    /// asked none in its view, and a spare waits. A spare joins and a member
    /// leaves. The call waits on the group, moments passing within it.
    fn reconfigure(&mut self) -> Result<(), Violation> {
        let Some((index, view)) = serving_primary(&self.runner) else { return Ok(()) };
        let Some(db) = self.database(index) else { return Ok(()) };
        let next = {
            let mut world = self.runner.world();
            let (id, spare) = (world.id(index), world.spare_to_add());
            world.epochs.propose(&mut self.rng, (id, view), spare)
        };
        let Some(next) = next else { return Ok(()) };
        let members: Vec<String> = next.iter().map(|id| format!("{}=node{}:1", id.0, id.0)).collect();
        // Deposed meanwhile, the call fails. The record may be committed
        // all the same, as the epochs entered tell.
        if db.reconfigure(&members.join(",")).is_ok() {
            self.report.reconfigured += 1;
        }
        self.runner.world().check()
    }

    /// Moves the group on `count` moments.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn moments(&mut self, count: u64) -> Result<(), Violation> {
        for _ in 0..count {
            let promoted = self.runner.primary();
            self.runner.moment()?;
            self.forget_stopped();
            let now = self.runner.primary();
            self.report.promoted += u64::from(now.is_some() && now != promoted && self.view(now) > 0);
        }
        Ok(())
    }

    /// The view replica `index` serves, 0 if none.
    fn view(&self, index: Option<usize>) -> u64 {
        index.and_then(|i| self.runner.driver(i)).and_then(|d| d.serving()).unwrap_or(0)
    }

    /// Replica `index` crashes now.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn crash(&mut self, index: usize) -> Result<(), Violation> {
        self.runner.crash(index)?;
        self.forget_stopped();
        Ok(())
    }

    /// The sessions of databases no longer serving the view they were
    /// opened in are let go, as their transactions were interrupted.
    fn forget_stopped(&mut self) {
        for index in 0..self.replicas() {
            let view = self.runner.driver(index).and_then(|d| d.serving());
            let mut kept = self.runner.host.kept();
            if kept.open.get(index).is_some_and(|open| open.as_ref().is_some_and(|(_, opened)| view != Some(*opened))) {
                kept.open[index] = None;
                kept.interrupted += 1;
            }
        }
    }

    /// How many replicas the group has.
    fn replicas(&self) -> usize {
        self.runner.world().replicas()
    }

    /// Where each replica's consensus stands, for a violation.
    fn standings(&self) -> String {
        (0..self.replicas())
            .map(|i| self.runner.driver(i).map_or_else(|| format!("{}: down", i + 1), |d| format!("{}: {}", i + 1, d.describe())))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The replica whose database serves as primary, if one does.
    pub fn primary(&self) -> Option<usize> {
        self.runner.primary()
    }

    /// The database of replica `index`, while it is up.
    pub fn database(&self, index: usize) -> Option<Database> {
        self.runner.host.database(index)
    }

    /// A database up, at random, takes a checkpoint, if it can. Holding the
    /// checkpoints' turn, it serves no state transfer meanwhile, as an
    /// export would wait on the turn on a node.
    fn checkpoint(&mut self) {
        let index = self.rng.index(self.replicas());
        let Some(db) = self.database(index) else { return };
        let following = self.runner.driver(index).is_some_and(|d| d.serving().is_none());
        let taken = db.checkpoint();
        let id = self.runner.world().id(index);
        self.runner
            .world()
            .note(id, &format!("checkpoint {}", taken.as_ref().map_or_else(|e| format!("failed: {e}"), |()| "taken".to_owned())));
        if taken.is_ok() && following {
            self.report.following_checkpoints += 1;
        }
    }

    /// The primary's database acts once, at random, unless it was asked a
    /// reconfiguration in its view, as it takes no change after.
    fn act(&mut self) -> Result<(), Violation> {
        let Some((index, _)) = serving_primary(&self.runner) else { return Ok(()) };
        let Some(db) = self.database(index) else { return Ok(()) };
        if rows(&db.session("APP"), "SELECT COUNT(*) FROM T").is_err() {
            // LIMITED is a user whose limits, way of signing in and default
            // role change at random, definitions each replica keeps
            // (RULES.md D1485, D2602, D2730). It makes the role DEFAULTED,
            // and no session of its stays open, so none ends as its
            // database is opened again. A change refused, as by a primary
            // no longer serving, is in no log, and the end compares what
            // the log holds. ADMIN is the user LIMITED, the owner, grants
            // USER_ADMIN at random (RULES.md D2741).
            let _ = db.create_user(LIMITED, b"limited");
            let _ = db.create_user(actions::ADMIN, b"admin");
            let owner = db.session(LIMITED);
            if owner.run(&format!("CREATE ROLE {DEFAULTED}")).is_ok() {
                let _ = owner.commit();
            }
            drop(owner);
            let _ = db.schema(SCHEMA);
            return self.runner.world().check();
        }
        let action = pick(&mut self.rng);
        self.next += 1;
        let key = self.next;
        match action {
            Action::Commit | Action::Rollback => self.end(index, action == Action::Commit),
            Action::Index => {
                let _ = db.create_index(&format!("T_V{key}"), "APP.T", &["V"], "btree");
            }
            Action::Setting => {
                let _ = db.set_setting("OPTIMIZER.MAX_PASSES", &number(key % 5 + 1));
            }
            Action::Limits => {
                // From 1 to 3, so each change is seen, 0 among none. One
                // refused is in no log, as a user not yet made is not.
                let most = u32::try_from(key % 3).unwrap() + 1;
                let limits = UserLimits { connections: Some(most), statements: Some(most), workers: key.is_multiple_of(2).then_some(most) };
                let _ = db.set_user_limits(LIMITED, limits);
                // How it signs in, each way in turn (RULES.md D2730).
                let way = match key % 3 {
                    0 => SignIn::Password,
                    1 => SignIn::Certificate,
                    _ => SignIn::PasswordOrCertificate,
                };
                let _ = db.set_sign_in(LIMITED, way, Some(b"limited"));
                let _ = db.set_default_role(LIMITED, key.is_multiple_of(3).then_some(DEFAULTED));
                actions::manage_users(&db, LIMITED, key);
            }
            Action::Insert | Action::Update | Action::Delete | Action::Undone | Action::Table => {
                let sql = self.statement(action, key);
                let view = self.view(Some(index));
                let (session, opened) = self.runner.host.take_open(index).unwrap_or_else(|| (db.session("APP"), view));
                for statement in sql {
                    let _ = session.run(&statement);
                }
                self.runner.host.keep_open(index, session, opened);
            }
        }
        self.runner.world().check()
    }

    /// The statements of `action`, its key `key`.
    fn statement(&mut self, action: Action, key: u64) -> Vec<String> {
        let some = self.rng.below(key);
        match action {
            Action::Insert => vec![format!("INSERT INTO T VALUES ({key}, {key})")],
            Action::Update => vec![format!("UPDATE T SET V = V + 1 WHERE K = {some}")],
            Action::Delete => vec![format!("DELETE FROM T WHERE K = {some}")],
            Action::Undone => vec![format!("INSERT INTO T VALUES ({some}, 0)")],
            // [EXTENSION] With remarks, one on T's column changed (RULES.md D3580).
            Action::Table => {
                let v = if some.is_multiple_of(3) { "NULL".to_owned() } else { format!("'v {some}'") };
                let (made, put) = (format!("CREATE TABLE U{key} (K INTEGER)"), format!("INSERT INTO U{key} VALUES ({key})"));
                vec![made, put, format!("COMMENT ON TABLE U{key} IS 'table {key}'"), format!("COMMENT ON COLUMN T.V IS {v}")]
            }
            Action::Commit | Action::Rollback | Action::Index | Action::Setting | Action::Limits => Vec::new(),
        }
    }

    /// Ends the open transaction of replica `index`'s database, if one is
    /// open: commits it, or rolls it back.
    fn end(&mut self, index: usize, commit: bool) {
        let Some((session, _)) = self.runner.host.take_open(index) else { return };
        if !commit {
            let _ = session.rollback();
            return;
        }
        match session.commit() {
            Ok(()) => self.report.committed += 1,
            Err(e) => self.report.in_doubt += u64::from(e.code == Code::InDoubt),
        }
    }

    /// Checks that the primary's database, holding `expected`, holds what a
    /// database made from the committed log alone holds. That one is fresh
    /// and following. It is given every record the checker saw committed,
    /// in order, but those it opened through.
    ///
    /// # Errors
    ///
    /// The database could not be made or given the records, or the primary
    /// holds other than it.
    fn checked_against_committed_log(&self, primary: usize, expected: &[String]) -> Result<(), Violation> {
        let driver = self.runner.driver(primary).ok_or_else(|| "the primary's driver is gone".to_owned())?;
        let records: Vec<(Lsn, Vec<u8>)> =
            self.runner.world().committed_log().iter().enumerate().map(|(i, r)| (Lsn(u64::try_from(i).unwrap() + 1), r.clone())).collect();
        let fs: Arc<dyn FileSystem> = Arc::new(VolatileFileSystem::new());
        let db = Database::new();
        let made = (|| {
            // What the driver knows committed the database follows as it opens (RULES.md D1413).
            let holds = open_following(&db, &fs, &driver)?;
            Standby::replay(&db, &mut records.into_iter().filter(|&(at, _)| at > holds).map(Ok))
        })();
        made.map_err(|e| format!("a database made from the committed log: {e}"))?;
        let canonical = held(&db);
        if expected != canonical {
            let of_primary: Vec<&String> = expected.iter().filter(|line| !canonical.contains(line)).collect();
            let of_log: Vec<&String> = canonical.iter().filter(|line| !expected.contains(line)).collect();
            let why = format!(
                "the primary {} differs from a database made from the committed log: it alone holds {of_primary:?}, the log alone {of_log:?}",
                primary + 1
            );
            return Err(self.runner.world().fail(&why));
        }
        Ok(())
    }

    /// The end, once its primary's reads are confirmed (`settle_reads`).
    /// The primary's open transaction is rolled back. Every backup
    /// must hold the committed log and what the primary holds, its rows and
    /// its catalog. Both must hold what a database made from the committed
    /// log alone holds. Every database whose replica left the group must be
    /// retired, refusing a read (SQLCODE -917). The outcomes told must agree
    /// with the log.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn compare(&mut self) -> Result<DatabaseReport, Violation> {
        self.settle_reads()?;
        let Some(primary) = self.primary() else {
            let standings = self.standings();
            return Err(self.runner.world().fail(&format!("no database serves after the calm; the replicas: {standings}")));
        };
        if let Some((session, _)) = self.runner.host.take_open(primary) {
            let _ = session.rollback();
        }
        self.end_reads(u64::MAX);
        let expected = held(&self.database(primary).unwrap());
        self.checked_against_committed_log(primary, &expected)?;
        let committed = u64::try_from(self.runner.world().committed_log().len()).unwrap();
        for index in (0..self.replicas()).filter(|&i| i != primary && self.runner.world().joined(i)) {
            if self.runner.world().left(index) {
                let refused = self.database(index).map(|db| rows(&db.session("APP"), "SELECT COUNT(*) FROM T").err());
                if !self.runner.world().removed_told(index) || refused != Some(Some(Code::TransactionState)) {
                    let why = format!("replica {} left the group but its database is not retired: {refused:?}", index + 1);
                    return Err(self.runner.world().fail(&why));
                }
                continue;
            }
            let holds = self.runner.driver(index).map_or(0, |d| d.holds().0);
            if holds != committed {
                let standing = self.runner.driver(index).map_or_else(|| "down".to_owned(), |d| d.describe());
                let why = format!("replica {} holds {holds} records of {committed}; its replica: {standing}", index + 1);
                return Err(self.runner.world().fail(&why));
            }
            let found = held(&self.database(index).unwrap());
            if found != expected {
                let of_replica: Vec<&String> = found.iter().filter(|line| !expected.contains(line)).collect();
                let of_primary: Vec<&String> = expected.iter().filter(|line| !found.contains(line)).collect();
                let standing = self.runner.driver(index).map_or_else(|| "down".to_owned(), |d| d.describe());
                let why = format!(
                    "replica {} differs from its primary {}: it alone holds {of_replica:?}, the primary alone {of_primary:?}; its replica: {standing}",
                    index + 1,
                    primary + 1
                );
                return Err(self.runner.world().fail(&why));
            }
            self.report.compared += 1;
        }
        self.report.reopened = self.runner.host.kept().opened;
        self.report.awaited = self.runner.host.kept().awaited;
        self.report.interrupted = self.runner.host.kept().interrupted;
        self.report.node_stops = self.runner.host.kept().plugged.1;
        self.spread_told();
        self.report.replication = self.runner.world().finish()?;
        self.report.replication.plugin_kills = self.runner.plugin_kills();
        Ok(self.report)
    }
}

/// Opens `db` over `fs` to follow, its log `driver`'s, with jobs run by
/// hand and no checkpoint by count of changes. It gives the position
/// through which the database holds the log.
fn open_following(db: &Database, fs: &Arc<dyn FileSystem>, driver: &Arc<Driver>) -> turborel::error::Result<Lsn> {
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into()))?;
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX))?;
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(driver))))?;
    db.open_following(fs, Path::new(DIR), &OpenOptions::default())
}

/// Runs `plan` from `seed` with real databases, each replica made by
/// `make`, then compares every backup with the primary.
///
/// # Errors
///
/// The first violation found, naming the seed.
pub fn simulate_databases(seed: u64, plan: &Plan, make: &Make) -> Result<DatabaseReport, Violation> {
    simulate_databases_plugged(seed, plan, make, None)
}

/// Runs `plan` as `simulate_databases` does, the replicas' parts served
/// by stand-in plug-ins as `plugging` says, each death stopping its node
/// (`Database::stop_node`) as its replica crashes.
///
/// # Errors
///
/// The first violation found, naming the seed.
pub fn simulate_databases_plugged(
    seed: u64,
    plan: &Plan,
    make: &Make,
    plugging: Option<super::Plugging>,
) -> Result<DatabaseReport, Violation> {
    let mut replicas = Replicas::plugged(seed, plan, make, plugging.map(|p| Plug::new(p, seed)))?;
    replicas.run()?;
    replicas.compare()
}
