//! A compute node whose promotion fails the same way at every try, in the
//! simulator (RULES.md D4282 to D4284). The test refuses the node's
//! promotions, keyed by the address only its node takes, so no other test
//! meets the refusal.

use super::*;
use turborel::diagnostics::{Diagnostics, Event};

use super::super::super::compute::{Writer, promote_refused};
use super::super::super::shown::Cluster;

/// The address of the node whose promotions are refused.
const ADDRESS: &str = "refused:7400";
/// The tries refused, each the same way.
const REFUSALS: usize = 8;
/// The seed run.
const SEED: u64 = 3;
/// The words of the refusal.
const REFUSAL: &str = "the promotion is refused";

/// What a range shows of its writer's failed tries.
type Shown = (Option<u64>, Option<String>);

/// Keeps the message of each failure its database is told of.
struct Failures(Arc<Mutex<Vec<String>>>);

impl Diagnostics for Failures {
    fn event(&self, event: &Event) {
        if let Event::Failed(e) = event {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(e.msg.clone());
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D4282, D4283, D4284. A compute node
/// whose promotion is refused the same way eight times, once it has
/// committed rows and the page node checkpointed them, puts each try off
/// by the tick doubled at each failure, so each is made no sooner than
/// that after the one before. While it waits its range shows the tries
/// failed in a row and the refusal, and its log tells the refusal once,
/// not at every try. The first try replays from the checkpoint the node
/// opened from, and each after from the page node's newest, past it,
/// none of the log it holds skipped. The
/// ninth try serves, every row committed held, and its range shows no
/// failure. Regression test (R-TEST-7): a writer whose promotion failed
/// alike tried again at every watch, told every failure, showed none, and
/// replayed the whole log from its first record each time.
#[test]
fn a_promotion_failing_alike_backs_off_shows_its_failure_once_and_replays_from_the_newest_checkpoint() {
    let (run, db, committed) = written();
    let told = Arc::new(Mutex::new(Vec::new()));
    db.set_diagnostics(Box::new(Failures(Arc::clone(&told)))).unwrap();
    let refusal = SqlError::new(Code::Io, REFUSAL.to_owned());
    promote_refused::refuse(ADDRESS, u64::try_from(REFUSALS).unwrap(), refusal);
    let writer = Arc::clone(run.computes.last().unwrap().0.writer());
    run.computes.last().unwrap().0.serve_again_next();
    let (tries, waiting) = tried(&run, &writer);

    assert_eq!(tries.len(), REFUSALS.saturating_add(1), "one try past the refusals");
    for (failed, pair) in (1_u64..).zip(tries.windows(2)) {
        let waited = pair[1].1.saturating_sub(pair[0].1);
        let wait = backoff_of(failed);
        assert!(waited >= wait, "try {} came {waited:?} after the one before, short of {wait:?}", failed.saturating_add(1));
    }
    assert_eq!(waiting, Some((Some(u64::try_from(REFUSALS).unwrap()), Some(REFUSAL.to_owned()))), "the range shows the failures");
    let refused = told.lock().unwrap().iter().filter(|msg| msg.as_str() == REFUSAL).count();
    assert_eq!(refused, 1, "the refusal is told once: {:?}", told.lock().unwrap());

    let first = tries[0].0;
    assert!(tries[1..].iter().all(|&(from, _)| from > first), "each try after the first replays from past where it did: {tries:?}");
    let newest = writer.ranges().pop().unwrap().checkpoint.unwrap();
    // The newest checkpoint holds the log before its position, from the
    // first record of a transaction it found open.
    let last = tries.last().unwrap().0;
    assert!(last <= newest && last > first, "the last try replays from within the newest checkpoint at {newest}: {tries:?}");

    assert_eq!(writer.ranges().pop().unwrap().tried, (Some(0), None), "a node serving shows no failure");
    assert!(run.eventually(|| holds_all(&db, &committed)), "the node holds every row: {}", lacks(&db, &committed));
    for (node, _) in &run.computes {
        node.stop();
    }
    run.pages.stop();
}

/// A run whose compute node at `ADDRESS` committed rows, which the page
/// node holds and checkpointed: the run, the node's database and the rows.
fn written() -> (Run, Database, Vec<u64>) {
    let mut run = Run::new(SEED);
    assert!(run.eventually(|| run.pages.replayed(1).is_some()), "the page node opens range 1");
    let db = run.compute_node_at(ADDRESS);
    let made = || db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K BIGINT PRIMARY KEY)").is_ok() || holding(&db).is_ok();
    assert!(run.eventually(made), "the schema is made");
    let (committed, last) = run.write(&db);
    assert!(committed.len() >= ENOUGH, "{} rows committed, the last refused so: {last}", committed.len());
    let page = || run.pages.database(1).unwrap();
    assert!(run.eventually(|| holds_all(&page(), &committed)), "the page node follows: {}", apart(&run, &db));
    page().checkpoint().unwrap();
    (run, db, committed)
}

/// Turns `run` until `writer` serves past the refusals, giving where each
/// try began, and what its range showed of its failures while it waited
/// after the last refusal.
fn tried(run: &Run, writer: &Writer) -> (Vec<promote_refused::Began>, Option<Shown>) {
    let tries = || promote_refused::began(ADDRESS);
    let mut waiting = None;
    let served = run.eventually(|| {
        let range = writer.ranges().pop().unwrap();
        if tries().len() == REFUSALS && range.state == WAITING_STATE {
            waiting.get_or_insert(range.tried);
        }
        tries().len() > REFUSALS && range.state == SERVING_STATE
    });
    assert!(served, "the node serves once the refusals end: {:?}", tries());
    (tries(), waiting)
}

/// The wait a node of the simulator makes after `failed` tries failed in
/// a row, its tick doubled and bounded by its patience.
fn backoff_of(failed: u64) -> Duration {
    let doublings = u32::try_from(failed.saturating_sub(1)).unwrap();
    TICK.saturating_mul(1_u32 << doublings).min(Duration::from_secs(60))
}

/// The state of a range its writer serves.
const SERVING_STATE: &str = crate::cluster::shown::SERVING;
/// The state of a range whose writer waits to try again.
const WAITING_STATE: &str = crate::cluster::shown::WAITING;
