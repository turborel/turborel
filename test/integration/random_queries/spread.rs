//! Random queries spread over members [EXTENSION] (RULES.md D1511 to
//! D1519, R-TEST-11). The generator's queries, and queries of the shapes
//! whose parts the costing spreads, are run alone, in parts on two
//! threads, and in parts spread over two members, the outcomes compared.
//! A member here is the database itself, serving each part on a thread of
//! its own over a link in memory (`Loopback`). So every part spread is cut,
//! written as a fragment, read back, read at the asking statement's
//! snapshot and gathered as over a group's links, the network aside. From
//! each query's seed a member is cut off, declines the part, fails a
//! morsel or is lost midway, and the morsels it held are read here. Each
//! member states threads of its own drawn from the seed, or none, as the
//! costing and the dealing of morsels count them (RULES.md D1518), and the
//! rows are the same whatever they state.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::{Database, Direct, Session};
use turborel::error::{Code, Result, SqlError};
use turborel::log::MemoryLog;
use turborel::parts::wire::Message;
use turborel::parts::{Member, PartLink, Spreader};

use super::{Outcome, Scope, agree, condition, filled, plan, query};
use crate::common::{Rng, exec, rows};

/// What a session reading in parts sets, so the small tables are read in
/// many morsels on two threads, the links counted as costing nothing, so
/// their parts spread.
pub(super) const PARTS: [&str; 4] = [
    "SET EXECUTOR.MORSEL_ROWS = 4",
    "SET EXECUTOR.PARALLEL_MIN_ROWS = 0",
    "SET EXECUTOR.DEGREE = 2",
    "SET EXECUTOR.SPREAD_MORSEL_COST = 0",
];

/// Of ten links a member opens, how many are cut off, declined, lost
/// midway and given a failed morsel. The rest serve.
const CUT: usize = 1;
const DECLINED: usize = 1;
const LOST: usize = 1;
const FAILED: usize = 1;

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
    SqlError::new(Code::Connection, "[TOOL] the link in memory is lost")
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
                Message::Done(m, counts, tally, Some(SqlError::new(Code::Io, "[TOOL] a member failed a morsel"))).encode()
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

/// The threads a member may state as its link opens, none among them,
/// and 0, which states none (RULES.md D1518).
const STATED: [Option<u32>; 5] = [None, Some(0), Some(1), Some(2), Some(4)];

/// Two members that are the database itself, each part served on a
/// thread of its own, a member's faults and the threads it states drawn
/// from the query's seed.
pub(super) struct Loopback {
    db: Mutex<Option<Database>>,
    rng: Mutex<Rng>,
    stated: Mutex<[Option<u32>; 2]>,
    served: Mutex<Vec<JoinHandle<()>>>,
}

impl Loopback {
    /// Members that are `db` itself, its spreader set to them, their
    /// faults drawn from seed 0 until `reseeded`.
    pub(super) fn set_on(db: &Database) -> Arc<Loopback> {
        let loopback = Arc::new(Loopback {
            db: Mutex::new(Some(db.clone())),
            rng: Mutex::new(Rng::new(0)),
            stated: Mutex::default(),
            served: Mutex::default(),
        });
        db.set_spreader(Some(Arc::clone(&loopback) as Arc<dyn Spreader>)).unwrap();
        loopback
    }

    /// Draws the members' faults, and the threads each states, from `seed`.
    pub(super) fn reseeded(&self, seed: u64) {
        let mut stating = Rng::new(seed ^ 0x5EED_0000_1518);
        *self.stated.lock().unwrap() = [STATED[stating.below(STATED.len())], STATED[stating.below(STATED.len())]];
        *self.rng.lock().unwrap() = Rng::new(seed);
    }

    /// Takes the spreader off `db` and lets the members go.
    pub(super) fn taken_off(&self, db: &Database) {
        db.set_spreader(None).unwrap();
        *self.db.lock().unwrap() = None;
    }

    /// Waits for every part served to end.
    pub(super) fn joined(&self) {
        for served in std::mem::take(&mut *self.served.lock().unwrap()) {
            served.join().unwrap();
        }
    }
}

impl Spreader for Loopback {
    fn members(&self) -> Vec<Member> {
        let [one, two] = *self.stated.lock().unwrap();
        vec![Member { id: 1, threads: one }, Member { id: 2, threads: two }]
    }

    fn open(&self, member: Member) -> Result<Box<dyn PartLink>> {
        let (fault, after) = {
            let mut rng = self.rng.lock().unwrap();
            (rng.below(10_usize), rng.below(8_usize))
        };
        if fault < CUT {
            return Err(SqlError::new(Code::Connection, "[TOOL] the member is cut off"));
        }
        let declines = fault < CUT + DECLINED;
        let lost_after = (CUT + DECLINED..CUT + DECLINED + LOST).contains(&fault).then_some(after);
        let fail = (CUT + DECLINED + LOST..CUT + DECLINED + LOST + FAILED).contains(&fault);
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
        let db = self.db.lock().unwrap().clone().ok_or_else(lost)?;
        let served = std::thread::Builder::new()
            .name(format!("loopback-member-{}", member.id))
            .spawn(move || {
                if declines {
                    if serving.recv(Duration::from_secs(10)).is_ok_and(|m| m.is_some()) {
                        drop(serving.send(Message::Declined("[TOOL] the member declines".into()).encode()));
                    }
                } else if let Err(e) = db.serve_part(&serving, Duration::ZERO) {
                    // A link lost, here or as the asking part ends, ends the
                    // part served with it.
                    assert_eq!(e.code, Code::Connection, "{e:?}");
                }
            })
            .map_err(|_| lost())?;
        self.served.lock().unwrap().push(served);
        Ok(Box::new(asking))
    }
}

/// A query of a shape whose part the costing spreads, over one table of
/// either store, its condition of no subquery: a grouping, set functions,
/// DISTINCT, an ordered scan, a window, or UNION ALL or EXCEPT of two.
fn spreadable(rng: &mut Rng) -> String {
    let scope = Scope { names: vec!["X".to_owned()], depth: 1 };
    let (t, u) = (rng.pick(&["A", "B", "C"]), rng.pick(&["A", "B"]));
    let (cond, other) = (condition(rng, &scope, 2), condition(rng, &scope, 1));
    let n = scope.number(rng);
    match rng.below(6_usize) {
        0 => format!("SELECT X.G, COUNT(*), SUM({n}) FROM {t} X WHERE {cond} GROUP BY X.G"),
        1 => format!("SELECT COUNT(*), MAX({n}), MIN(X.S) FROM {t} X WHERE {cond}"),
        2 => format!("SELECT DISTINCT X.G FROM {t} X WHERE {cond}"),
        3 => format!("SELECT X.K, {n} FROM {t} X WHERE {cond} ORDER BY 1"),
        4 => format!("SELECT X.K, SUM({n}) OVER (PARTITION BY X.G ORDER BY X.K) FROM {t} X WHERE {cond} ORDER BY 1"),
        _ => format!("SELECT X.K FROM {t} X WHERE {cond} {} SELECT X.K FROM {u} X WHERE {other}", rng.pick(&["UNION ALL", "EXCEPT"])),
    }
}

/// The text EXPLAIN `sql` gives in `s`, as a direct statement, or none.
pub(super) fn explained(s: &Session, sql: &str) -> String {
    let text = match s.direct(sql) {
        Ok(Direct::Rows(mut c)) => {
            let mut lines = Vec::new();
            while let Ok(Some(r)) = c.fetch() {
                lines.push(r.iter().map(ToString::to_string).collect::<String>());
            }
            lines.join("\n")
        }
        _ => String::new(),
    };
    drop(s.rollback());
    text
}

/// The sessions a query is read in, as `random_queries_answer_alike_spread_over_members`
/// compares them. They are alone, in parts on two threads, those spread
/// over two members, and on one thread spread over two members.
fn sessions(db: &Database) -> [Session; 4] {
    let all = [db.session("Q"), db.session("Q"), db.session("Q"), db.session("Q")];
    for s in &all[1..] {
        for set in PARTS {
            exec(s, set).unwrap();
        }
    }
    exec(&all[2], "SET EXECUTOR.SPREAD_MEMBERS = 2").unwrap();
    exec(&all[3], "SET EXECUTOR.DEGREE = 1").unwrap();
    exec(&all[3], "SET EXECUTOR.SPREAD_MEMBERS = 2").unwrap();
    all
}

/// Verifies: [EXTENSION] RULES.md D1511, D1514, D1518, D1519; R-TEST-11.
/// Random queries, half of the generator's and half of the shapes whose
/// parts the costing spreads, give the same outcome alone, in parts on two
/// threads, spread over two members, and on one thread spread over two
/// members, the members cut off, declining, failing a
/// morsel or lost midway at random. Some are planned on one thread to
/// spread, a part of degree 1 whose members take its morsels. How many of a seed's spreadable
/// queries the costing spreads turns on how many rows their conditions
/// keep, so past the queries asked more spreadable ones are made until a
/// quarter of that count have been planned to spread. Each seed then
/// spreads as much work, and one that falls short within as many again
/// fails. Members give morsels of some and have morsels read here of
/// others, so both ways are taken. Each query is made from a seed of its
/// own, and a failure prints it and the SQL.
#[test]
fn random_queries_answer_alike_spread_over_members() {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    let db = filled(db);
    let loopback = Loopback::set_on(&db);
    let (seed, count) = plan();
    let mut seeds = Rng::new(seed ^ 0x5EED_0000_1511);
    let [alone, parts, spread, single] = sessions(&db);
    let (mut spreadable_count, mut planned, mut given, mut reread, mut alone_spread) = (0_usize, 0_usize, 0_usize, 0_usize, 0_usize);
    let target = usize::try_from(count.div_ceil(4)).unwrap();
    let mut i = 0_u64;
    while i < count || (planned < target && i < count.saturating_mul(2)) {
        let own = seeds.next();
        let shaped = i >= count || i % 2 == 1;
        i += 1;
        let sql = if shaped { spreadable(&mut Rng::new(own)) } else { query(&mut Rng::new(own)) };
        loopback.reseeded(own);
        let outcomes: [Outcome; 4] = [rows(&alone, &sql), rows(&parts, &sql), rows(&spread, &sql), rows(&single, &sql)];
        loopback.joined();
        assert!(
            outcomes.iter().all(|o| agree(&sql, &outcomes[0], o)),
            "TURBOREL_QUERY_SEED={own}: {sql}\nalone: {:?}\nin parts: {:?}\nspread: {:?}\none thread spread: {:?}",
            outcomes[0],
            outcomes[1],
            outcomes[2],
            outcomes[3]
        );
        if shaped {
            spreadable_count += 1;
            planned += usize::from(explained(&spread, &format!("EXPLAIN {sql}")).contains("spread over up to"));
            let one = explained(&single, &format!("EXPLAIN {sql}"));
            alone_spread += usize::from(one.contains("degree=1,") && one.contains("spread over up to"));
            let analyzed = explained(&spread, &format!("EXPLAIN ANALYZE {sql}"));
            loopback.joined();
            given += usize::from(analyzed.contains("morsels on members=") && !analyzed.contains("morsels on members=0"));
            reread += usize::from(analyzed.contains("rerun here=") && !analyzed.contains("rerun here=0"));
        }
    }
    loopback.taken_off(&db);
    assert!(
        planned >= target,
        "TURBOREL_QUERY_SEED={seed}: {planned} of {spreadable_count} spreadable queries planned to spread, short of {target}"
    );
    assert!(given > 0 && reread > 0, "members gave morsels of {given} queries, and had them read here of {reread}");
    assert!(alone_spread > 0, "TURBOREL_QUERY_SEED={seed}: no query planned on one thread to spread");
}
