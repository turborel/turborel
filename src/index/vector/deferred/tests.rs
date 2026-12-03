//! Unit tests of a vector engine opened on first use (RULES.md D1495,
//! R-TEST-1), over an engine that counts its opens and its calls.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use super::*;
use crate::index::vector::default_desc;
use crate::index::{Approximation, FilterHint};

/// What the counting engine and its opener share.
#[derive(Default)]
struct Counts {
    opens: AtomicUsize,
    flushes: AtomicUsize,
    retunes: AtomicUsize,
    follows: AtomicUsize,
    links: AtomicUsize,
    runs: AtomicUsize,
    loads: AtomicUsize,
    trains: AtomicUsize,
    refuse: AtomicBool,
}

/// An engine of one fixed row, counting what is asked of it.
struct Counting(Arc<Counts>);

impl Engine for Counting {
    const METHOD: &'static str = "counting";
    const LIST_OPTION: &'static str = "COUNTING.LIST";
    const LINKED: bool = true;
    const WALKS: bool = true;
    fn meta(&self) -> PageId {
        PageId(7)
    }
    fn insert(&self, _vector: &[f32], _row: u64) -> Result<()> {
        Ok(())
    }
    fn insert_run(&self, _run: &[(Vec<f32>, u64)]) -> Result<()> {
        self.0.runs.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn remove(&self, _vector: &[f32], _row: u64) -> Result<()> {
        Ok(())
    }
    fn rows(&self, _vector: &[f32]) -> Result<Vec<u64>> {
        Ok(vec![1])
    }
    fn holds(&self, _vector: &[f32], row: u64) -> Result<bool> {
        Ok(row == 1)
    }
    fn load(&self, _entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        self.0.loads.fetch_add(spread.degree(), Ordering::SeqCst);
        Ok(())
    }
    fn spreads(&self, kind: LoadKind) -> bool {
        kind == LoadKind::Whole
    }
    fn concurrent(&self, kind: LoadKind) -> bool {
        kind == LoadKind::BesideWriters
    }
    fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        self.0.trains.fetch_add(spread.degree(), Ordering::SeqCst);
        Ok(true)
    }
    fn loaded(&self, _kind: LoadKind) -> Result<()> {
        self.0.flushes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
        Box::new(std::iter::once(Ok(1)))
    }
    fn contents(&self) -> Result<crate::index::Contents> {
        Ok(crate::index::Contents::default())
    }
    fn search(&self, _query: &[f32], _ask: &Ask, _filter: Option<&mut dyn FnMut(u64) -> bool>) -> Result<Vec<(f32, u64)>> {
        Ok(vec![(0.0, 1)])
    }
    fn live(&self) -> Option<u64> {
        Some(1)
    }
    fn maintenance_due(&self) -> bool {
        false
    }
    fn maintain(&self) -> Result<bool> {
        Ok(false)
    }
    fn flush(&self) -> Result<()> {
        self.0.flushes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn free(&self) -> Result<()> {
        Ok(())
    }
    fn retune(&self, _desc: &IndexDesc) {
        self.0.retunes.fetch_add(1, Ordering::SeqCst);
    }
    fn follow(&self, _following: bool) {
        self.0.follows.fetch_add(1, Ordering::SeqCst);
    }
    fn logs_structure(&self) -> bool {
        false
    }
    fn link_to(&self, _sink: Option<Arc<dyn LinkSink>>, _whole: bool) -> Result<()> {
        self.0.links.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn structure_seq(&self) -> Option<u64> {
        Some(5)
    }
    fn walk(&self, ask: &Ask) -> Option<crate::index::Walk> {
        Some(crate::index::Walk { expanded: 3, given: ask.wanted })
    }
}

/// A request for the nearest row.
fn ask() -> Ask {
    let a = Approximation {
        first: 1,
        search_list: None,
        beam_width: None,
        probes: None,
        accuracy: None,
        widen: 1,
        radius: None,
        filter: FilterHint::None,
    };
    Ask::of(&a)
}

/// A deferred counting engine of meta page 7, its counts, and an opener
/// that refuses while `refuse` is set, as a budget with no room does.
fn deferred() -> (Deferred<Counting>, Arc<Counts>) {
    let counts = Arc::new(Counts::default());
    let shared = Arc::clone(&counts);
    let open: Opener<Counting> = Box::new(move || {
        if shared.refuse.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Resources, "[DESIGN] no room"));
        }
        shared.opens.fetch_add(1, Ordering::SeqCst);
        Ok(Counting(Arc::clone(&shared)))
    });
    (Deferred::later(PageId(7), open), counts)
}

/// Verifies: [DESIGN] RULES.md D1495. An engine deferred is not opened by
/// being made, nor by its meta page, a checkpoint's flush or a look at
/// whether maintenance is due, which it is while not opened. Its first
/// search opens it and answers as the engine does; later calls open it no
/// more. A flush once it is opened reaches the engine.
#[test]
fn a_deferred_engine_opens_on_its_first_use_alone() {
    let (engine, counts) = deferred();
    assert_eq!(engine.meta(), PageId(7));
    engine.flush().unwrap();
    assert!(engine.maintenance_due(), "due, so the maintenance job opens it");
    assert_eq!(counts.opens.load(Ordering::SeqCst), 0, "nothing opened it");
    assert_eq!(counts.flushes.load(Ordering::SeqCst), 0, "a flush of one not opened writes nothing");
    assert_eq!(engine.search(&[0.0], &ask(), None).unwrap(), vec![(0.0, 1)]);
    assert_eq!(engine.rows(&[0.0]).unwrap(), vec![1]);
    assert_eq!(engine.live(), Some(1));
    assert!(!engine.maintenance_due(), "the engine's own answer once open");
    engine.flush().unwrap();
    assert_eq!(counts.opens.load(Ordering::SeqCst), 1);
    assert_eq!(counts.flushes.load(Ordering::SeqCst), 1);
}

/// Verifies: [DESIGN] RULES.md D1495. The maintenance job's call opens a
/// deferred engine and counts as work done, so the job goes round again
/// for what the engine has due. Once it is opened, maintenance is the
/// engine's own, here none. MC/DC of the work answered (R-TEST-8) pairs
/// an open with no work of the engine's, work done, with neither, none.
#[test]
fn maintenance_opens_a_deferred_engine_as_work_done() {
    let (engine, counts) = deferred();
    assert!(engine.maintain().unwrap(), "the open is work done");
    assert!(!engine.maintain().unwrap(), "then the engine's own, none");
    assert_eq!(counts.opens.load(Ordering::SeqCst), 1);
}

/// Verifies: [DESIGN] RULES.md D1495. An open that fails leaves the
/// engine deferred, the error given, and a later call opens it once the
/// cause is gone. A count asked meanwhile is unknown, not an error. A
/// retune given while it cannot be opened reaches the engine once it is.
#[test]
fn a_failed_open_is_tried_again_and_keeps_a_retune() {
    let (engine, counts) = deferred();
    counts.refuse.store(true, Ordering::SeqCst);
    assert_eq!(engine.search(&[0.0], &ask(), None).unwrap_err().code, Code::Resources);
    assert_eq!(engine.live(), None);
    engine.retune(&default_desc("counting"));
    assert!(engine.entries().next().unwrap().is_err(), "the error, as an entry");
    assert_eq!(counts.retunes.load(Ordering::SeqCst), 0);
    counts.refuse.store(false, Ordering::SeqCst);
    assert_eq!(engine.entries().map(Result::unwrap).collect::<Vec<_>>(), vec![1]);
    assert_eq!((counts.opens.load(Ordering::SeqCst), counts.retunes.load(Ordering::SeqCst)), (1, 1));
}

/// Verifies: [DESIGN] RULES.md D1495. Calls that race to open a deferred
/// engine, as a query, a write and the maintenance job may, open it once.
/// Each gets the one engine, the calls that came during the open waiting
/// for it.
#[test]
fn racing_first_uses_open_a_deferred_engine_once() {
    const RACERS: usize = 8;
    let (engine, counts) = deferred();
    let start = Barrier::new(RACERS);
    std::thread::scope(|s| {
        for n in 0..RACERS {
            let (engine, start) = (&engine, &start);
            s.spawn(move || {
                start.wait();
                match n.checked_rem(3).unwrap() {
                    0 => assert_eq!(engine.search(&[0.0], &ask(), None).unwrap().len(), 1),
                    1 => engine.insert(&[0.0], 2).unwrap(),
                    _ => assert!(engine.maintain().is_ok()),
                }
            });
        }
    });
    assert_eq!(counts.opens.load(Ordering::SeqCst), 1);
}

/// Verifies: [DESIGN] RULES.md D1495. An engine made or opened at once is
/// open from the first, and a deferred engine is never asked to open.
#[test]
fn an_engine_given_now_is_open_from_the_first() {
    let counts = Arc::new(Counts::default());
    let engine = Deferred::now(Counting(Arc::clone(&counts)));
    assert!(engine.opened().is_some());
    assert!(!engine.maintenance_due());
    engine.flush().unwrap();
    assert_eq!(counts.flushes.load(Ordering::SeqCst), 1);
}

/// Verifies: [DESIGN] RULES.md D1495, D1584. A deferred engine told it
/// follows a log and given the sink of its structure's changes as the
/// database opens is not opened by them, and says its method logs its
/// structure. Its first use opens it and gives the engine both, once.
/// Opened, it is told at once, and its count and whether it logs its
/// structure are the engine's. A whole run's sink opens it.
#[test]
fn a_deferred_engine_keeps_what_it_is_told_until_it_opens() {
    let (engine, counts) = deferred();
    engine.follow(true);
    engine.link_to(None, false).unwrap();
    assert!(engine.logs_structure(), "its method's, unopened");
    assert!(!engine.awaits_whole());
    let told = |c: &Counts| (c.opens.load(Ordering::SeqCst), c.follows.load(Ordering::SeqCst), c.links.load(Ordering::SeqCst));
    assert_eq!(told(&counts), (0, 0, 0));
    assert_eq!(engine.search(&[0.0], &ask(), None).unwrap(), vec![(0.0, 1)]);
    assert_eq!(told(&counts), (1, 1, 1), "given once as it opened");
    engine.follow(false);
    assert_eq!(told(&counts), (1, 2, 1), "told at once, opened");
    assert!(!engine.logs_structure(), "the engine's own, opened");
    assert_eq!(engine.structure_seq(), Some(5));
    let (whole, more) = deferred();
    whole.link_to(None, true).unwrap();
    assert_eq!(told(&more), (1, 0, 1), "a whole run opens it");
}

/// A spread of four threads that runs its pieces on the calling thread.
struct Four;

impl Spread for Four {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, count: usize, work: crate::engine::spread::Piece) -> Result<()> {
        (0..count).try_for_each(|n| work(n))
    }
}

/// Verifies: [DESIGN] RULES.md D1495, D1565, D1569. An engine deferred
/// answers each method of the trait whose body is a default as its engine
/// does, opening it to ask: a whole load is spread, a load beside writers
/// is inserts at once, a run of inserts reaches the engine as one run, a
/// load is handed the spread of four threads, a concurrent load's end
/// reaches it too, and so does a build's training, handed the same spread.
#[test]
fn a_deferred_engine_answers_every_default_as_its_engine() {
    let (engine, counts) = deferred();
    assert!(engine.spreads(LoadKind::Whole) && !engine.spreads(LoadKind::BesideWriters));
    assert!(engine.concurrent(LoadKind::BesideWriters) && !engine.concurrent(LoadKind::Whole));
    engine.insert_run(&[(vec![0.0], 1), (vec![1.0], 2)]).unwrap();
    assert_eq!(counts.runs.load(Ordering::SeqCst), 1);
    engine.load(&mut std::iter::empty(), &Four).unwrap();
    assert_eq!(counts.loads.load(Ordering::SeqCst), 4);
    engine.loaded(LoadKind::Whole).unwrap();
    assert_eq!(counts.flushes.load(Ordering::SeqCst), 1);
    assert!(engine.train_built(&Four).unwrap());
    assert_eq!(counts.trains.load(Ordering::SeqCst), 4);
    assert_eq!(counts.opens.load(Ordering::SeqCst), 1);
}

/// Verifies: [DESIGN] RULES.md D1584, D1495. A deferred engine cuts its
/// reads into shares of a whole walk as its engine does, and its walk is
/// its engine's, opened to give it.
#[test]
fn a_deferred_engine_walks_as_its_engine_does() {
    const { assert!(<Deferred<Counting> as Engine>::WALKS) };
    let (engine, counts) = deferred();
    assert_eq!(engine.walk(&ask()), Some(crate::index::Walk { expanded: 3, given: 1 }));
    assert_eq!(counts.opens.load(Ordering::SeqCst), 1, "opened to walk");
}
