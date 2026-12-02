//! \[EXTENSION\] Reads spread over the members of a simulated group
//! (RULES.md D1511 to D1519, R-TEST-11). Each replica's database is given
//! a spreader (`Sim`) whose members are the other replicas' databases up,
//! each part served on a thread of its own over a link in memory. A
//! reader on the primary's database takes its snapshot, writers act
//! beside it a while, and the group moves on some moments with no writer,
//! so the backups may apply the log through it. The reader then reads a
//! query spread over two members, and again alone, in the same snapshot,
//! and the rows must be the same. A member behind declines the part, and
//! from the seed a member is cut off, declines it, fails a morsel or is
//! lost midway. Whatever a member does not give is read here.
//!
//! The link is the one the core's random queries use
//! (`test/integration/random_queries/spread.rs`), written again here as
//! the core's tests cannot reach this crate's database fixtures.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::{Database, Session};
use turborel::error::{Code, Result, SqlError};
use turborel::parts::wire::Message;
use turborel::parts::{Member, PartLink, Spreader};

use super::{Kept, Replicas, serving_primary};
use crate::database::rows;

/// What a reader reading in parts sets, so a small table is read in many
/// morsels on two threads, its links counted as costing nothing, so its
/// parts spread.
const PARTS: [&str; 4] = [
    "SET EXECUTOR.MORSEL_ROWS = 4",
    "SET EXECUTOR.PARALLEL_MIN_ROWS = 0",
    "SET EXECUTOR.DEGREE = 2",
    "SET EXECUTOR.SPREAD_MORSEL_COST = 0",
];
/// The moments a reader's snapshot is held, writers acting, at most.
const HELD_MOMENTS: u64 = 40;
/// The moments the group moves on with no writer before the reader reads,
/// enough for a backup to apply what the primary logged: the commit's
/// round trip and a tick, past the frames held up a while.
const QUIET_MOMENTS: u64 = 30;
/// Per mille of the links a member opens cut off, declined, lost midway
/// and given a failed morsel. The rest serve.
const CUT: u64 = 100;
const DECLINED: u64 = 100;
const LOST: u64 = 100;
const FAILED: u64 = 100;

/// What the spreaders of a run did, counted.
#[derive(Default)]
pub(super) struct Counts {
    pub(super) opened: AtomicU64,
    pub(super) cut: AtomicU64,
    pub(super) declined: AtomicU64,
    pub(super) lost: AtomicU64,
    pub(super) failed: AtomicU64,
}

/// One end of a link in memory. A member's end may be lost after so many
/// messages it sent, or fail the first morsel it ends. A link lost sends
/// and takes in nothing more, at either end, as a connection closed.
struct End {
    out: Mutex<Option<Sender<Vec<u8>>>>,
    from: Mutex<Receiver<Vec<u8>>>,
    lost_after: Option<usize>,
    sent: AtomicUsize,
    fail: AtomicBool,
}

/// The error of a link lost.
fn lost() -> SqlError {
    SqlError::new(Code::Connection, "[TOOL] the simulated link is lost")
}

impl PartLink for End {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        if self.lost_after.is_some_and(|k| self.sent.fetch_add(1, Ordering::AcqRel) >= k) {
            // The other end finds it closed, and this end takes in no more.
            drop(self.out.lock().unwrap().take());
            return Err(lost());
        }
        let message = match Message::decode(&message) {
            Ok(Message::Done(m, counts, tally, None)) if self.fail.swap(false, Ordering::AcqRel) => {
                Message::Done(m, counts, tally, Some(SqlError::new(Code::Io, "[TOOL] a simulated member failed a morsel"))).encode()
            }
            _ => message,
        };
        self.out.lock().unwrap().as_ref().ok_or_else(lost)?.send(message).map_err(|_| lost())
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        if self.out.lock().unwrap().is_none() {
            return Err(lost());
        }
        match self.from.lock().unwrap().recv_timeout(wait) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(lost()),
        }
    }
}

/// The spreader of replica `me`'s database. Its members are the other
/// replicas whose databases are up. A member's fault is drawn from the
/// read's seed and the member's number, so the run is made again from its
/// seed whichever member's link opens first.
pub(super) struct Sim {
    pub(super) kept: Weak<Mutex<Kept>>,
    pub(super) me: usize,
    pub(super) seed: Arc<AtomicU64>,
    pub(super) counts: Arc<Counts>,
    pub(super) served: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Sim {
    /// The threads member `id` states as its link opens, drawn from the
    /// read's seed and its number, none among them (RULES.md D1518).
    fn stated(&self, id: u32) -> Option<u32> {
        let mut rng = super::Rng::new(self.seed.load(Ordering::Acquire) ^ u64::from(id).wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
        [None, Some(1), Some(2), Some(4)].get(usize::try_from(rng.below(4)).unwrap_or(0)).copied().flatten()
    }

    /// The database of member `member`, if it is up.
    fn database(&self, member: Member) -> Option<Database> {
        let kept = self.kept.upgrade()?;
        let kept = kept.lock().unwrap();
        kept.databases.get(usize::try_from(member.id).ok()?).cloned().flatten()
    }
}

impl Spreader for Sim {
    fn members(&self) -> Vec<Member> {
        let Some(kept) = self.kept.upgrade() else { return Vec::new() };
        let kept = kept.lock().unwrap();
        (0..kept.databases.len())
            .filter(|&i| i != self.me && kept.databases[i].is_some())
            .filter_map(|i| u32::try_from(i).ok().map(|id| Member { id, threads: self.stated(id) }))
            .collect()
    }

    fn open(&self, member: Member) -> Result<Box<dyn PartLink>> {
        let mut rng = super::Rng::new(self.seed.load(Ordering::Acquire) ^ u64::from(member.id).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (fault, after) = (rng.below(1000), usize::try_from(rng.below(8)).unwrap());
        self.counts.opened.fetch_add(1, Ordering::AcqRel);
        let counted = |count: &AtomicU64| count.fetch_add(1, Ordering::AcqRel);
        let db = self.database(member).ok_or_else(lost)?;
        if fault < CUT {
            counted(&self.counts.cut);
            return Err(SqlError::new(Code::Connection, "[TOOL] the simulated member is cut off"));
        }
        let declines = fault < CUT + DECLINED;
        let lost_after = (CUT + DECLINED..CUT + DECLINED + LOST).contains(&fault).then_some(after);
        let fail = (CUT + DECLINED + LOST..CUT + DECLINED + LOST + FAILED).contains(&fault);
        let kind = if declines {
            &self.counts.declined
        } else if lost_after.is_some() {
            &self.counts.lost
        } else {
            &self.counts.failed
        };
        if declines || lost_after.is_some() || fail {
            counted(kind);
        }
        let ((to_member, at_member), (to_here, here)) = (mpsc::channel(), mpsc::channel());
        let asking = End {
            out: Mutex::new(Some(to_member)),
            from: Mutex::new(here),
            lost_after: None,
            sent: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
        };
        let serving: Arc<dyn PartLink> = Arc::new(End {
            out: Mutex::new(Some(to_here)),
            from: Mutex::new(at_member),
            lost_after,
            sent: AtomicUsize::new(0),
            fail: AtomicBool::new(fail),
        });
        let handle = std::thread::Builder::new()
            .name(format!("sim-member-{}", member.id))
            .spawn(move || served(&db, &serving, declines))
            .map_err(|_| lost())?;
        self.served.lock().unwrap().push(handle);
        Ok(Box::new(asking))
    }
}

/// Serves the part `serving` carries of `db`, or declines it. A member
/// serves at once or declines, its log applied as the moments left it, so
/// the run is made again from its seed.
fn served(db: &Database, serving: &Arc<dyn PartLink>, declines: bool) {
    if declines {
        if serving.recv(Duration::from_secs(10)).is_ok_and(|m| m.is_some()) {
            drop(serving.send(Message::Declined("[TOOL] the simulated member declines".into()).encode()));
        }
    } else if let Err(e) = db.serve_part(serving, Duration::ZERO) {
        // A link lost, here or as the asking part ends, ends the part
        // served with it.
        assert_eq!(e.code, Code::Connection, "{e:?}");
    }
}

/// A reader's query, from `pick`, over T: set functions of a selection,
/// a grouping, or an ordered selection.
fn query(pick: u64) -> String {
    let r = pick % 7;
    match pick % 3 {
        0 => format!("SELECT COUNT(*), SUM(V), MAX(K) FROM T WHERE MOD(K, 7) = {r}"),
        1 => format!("SELECT MOD(V, 5), COUNT(*), MIN(K) FROM T WHERE MOD(K, 3) <> {} GROUP BY MOD(V, 5)", r % 3),
        _ => format!("SELECT K, V FROM T WHERE MOD(K, 7) = {r} ORDER BY K"),
    }
}

/// The rows of `sql` in `s`, sorted, or its error.
fn sorted(s: &Session, sql: &str) -> std::result::Result<Vec<String>, Code> {
    rows(s, sql).map(|mut found| {
        found.sort();
        found
    })
}

impl Replicas {
    /// A spread read, as the module says, if the primary's database serves.
    /// Its snapshot is taken now, and it reads once the moments it is held
    /// and the quiet ones passed, if the primary serves the same view
    /// still.
    ///
    /// # Errors
    ///
    /// The first violation found, a spread read's rows unlike those read
    /// alone among them.
    pub(super) fn spread_read(&mut self) -> std::result::Result<(), super::Violation> {
        let Some((index, view)) = serving_primary(&self.runner) else { return Ok(()) };
        let Some(db) = self.database(index) else { return Ok(()) };
        let s = db.session("APP");
        if rows(&s, "SELECT COUNT(*) FROM T").is_err() || PARTS.iter().any(|set| s.run(set).is_err()) {
            return Ok(());
        }
        let held = self.rng.between(1, HELD_MOMENTS);
        let until = self.runner.world().now() + held;
        while self.runner.world().now() < until && !self.runner.world().over() {
            self.moments(1)?;
            if self.rng.chance(self.runner.plan.append) {
                self.act()?;
            }
        }
        self.moments(QUIET_MOMENTS)?;
        if serving_primary(&self.runner) != Some((index, view)) {
            return Ok(());
        }
        let Some(spreading) = self.runner.host.kept().spreading.clone() else { return Ok(()) };
        let (seed, sql) = (self.rng.bits(), query(self.rng.bits()));
        spreading.seed.store(seed, Ordering::Release);
        let spread = s.run("SET EXECUTOR.SPREAD_MEMBERS = 2").map_err(|e| e.code).and_then(|_| sorted(&s, &sql));
        spreading.joined();
        let alone = ["SET EXECUTOR.SPREAD_MEMBERS = 0", "SET EXECUTOR.DEGREE = 1"]
            .iter()
            .try_for_each(|set| s.run(set).map(drop))
            .map_err(|e| e.code);
        let alone = alone.and_then(|()| sorted(&s, &sql));
        drop(s.rollback());
        match (&spread, &alone) {
            (Ok(a), Ok(b)) if a == b => {
                self.report.spread_reads += 1;
                Ok(())
            }
            // The primary stopped serving as it read, which both reads
            // then find.
            (Err(a), Err(b)) if a == b => Ok(()),
            _ => Err(self.runner.world().fail(&format!("{sql}: spread over members {spread:?}, read alone {alone:?}"))),
        }
    }
}

impl Replicas {
    /// What the spreaders did, told in the report.
    pub(super) fn spread_told(&mut self) {
        let Some(spreading) = self.runner.host.kept().spreading.clone() else { return };
        let count = |c: &AtomicU64| c.load(Ordering::Acquire);
        let c = &spreading.counts;
        self.report.spread_links = count(&c.opened);
        self.report.spread_faults = [count(&c.cut), count(&c.declined), count(&c.lost), count(&c.failed)];
    }
}

/// The spreading of a run, shared by its replicas' spreaders.
#[derive(Default)]
pub(super) struct Spreading {
    pub(super) seed: Arc<AtomicU64>,
    pub(super) counts: Arc<Counts>,
    pub(super) served: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Spreading {
    /// Waits for every part served to end.
    pub(super) fn joined(&self) {
        for served in std::mem::take(&mut *self.served.lock().unwrap()) {
            served.join().unwrap();
        }
    }

    /// The spreader of replica `me`'s database, of what `kept` keeps.
    pub(super) fn of(&self, kept: Weak<Mutex<Kept>>, me: usize) -> Sim {
        Sim { kept, me, seed: Arc::clone(&self.seed), counts: Arc::clone(&self.counts), served: Arc::clone(&self.served) }
    }
}
