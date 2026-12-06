// Unit tests of a link's queue, its bound and its count (RULES.md
// R-TEST-1, D3303).

use turborel::memory::DEFAULT_BUDGET;
use turborel_replication::capabilities::tags;

use super::*;

/// A frame of `tag`, `len` bytes long, shared.
fn frame(tag: u8, len: usize) -> Arc<[u8]> {
    let mut out = vec![0_u8; len];
    out[0] = tag;
    Arc::from(out)
}

/// The tags and lengths waiting in `queue`, oldest first, taken.
fn taken(queue: &Queue) -> Vec<(u8, usize)> {
    std::iter::from_fn(|| queue.pop()).map(|f| (f[0], f.len())).collect()
}

/// A bound no test reaches.
const NO_BOUND: usize = usize::MAX;

/// Verifies: [DESIGN] RULES.md D3303. A frame of a tag a newer one makes
/// useless removes the older of its tag waiting, and is put at the end,
/// after the PREPARE that came between, so the order holds. Frames of
/// other tags stay. Regression test (R-TEST-7). Every DOVIEWCHANGE resent
/// at a heartbeat waited in the queue of a link that could not carry it.
#[test]
fn a_newer_frame_of_a_kind_replaces_the_older_at_the_end() {
    let queue = Queue::new(Arc::default());
    assert_eq!(queue.push(frame(tags::DO_VIEW_CHANGE, 50), NO_BOUND), Queued::Waiting);
    queue.push(frame(tags::PREPARE, 10), NO_BOUND);
    queue.push(frame(tags::COMMIT, 5), NO_BOUND);
    queue.push(frame(tags::DO_VIEW_CHANGE, 60), NO_BOUND);
    queue.push(frame(tags::PREPARE_OK, 7), NO_BOUND);
    queue.push(frame(tags::PREPARE_OK, 8), NO_BOUND);
    assert_eq!(queue.sends.bytes(), 90, "the older DOVIEWCHANGE no more counted");
    let left = [(tags::PREPARE, 10), (tags::COMMIT, 5), (tags::DO_VIEW_CHANGE, 60), (tags::PREPARE_OK, 7), (tags::PREPARE_OK, 8)];
    assert_eq!(taken(&queue), left);
    assert_eq!(queue.sends.bytes(), 0);
}

/// Verifies: [DESIGN] RULES.md D3303. Frames that may not be replaced are
/// queued up to the bound, and one past it is dropped. The first drop is
/// told, and the next are counted and told with their count only once
/// `TOLD_EVERY` has passed, however often the link drops and queues
/// between. The first frame is
/// always queued, past the bound or not, so a large one crosses. A frame
/// that may be replaced is queued past the bound. Regression test
/// (R-TEST-7). A queue was bounded in frames alone, and held many GB.
#[test]
fn a_frame_past_the_bound_is_dropped_and_the_first_drop_told() {
    let queue = Queue::new(Arc::default());
    assert_eq!(queue.push(frame(tags::PREPARE, 500), 100), Queued::Waiting, "the first always");
    let now = Instant::now();
    assert_eq!(queue.push_at(frame(tags::PREPARE, 1), 100, now), Queued::Dropped { told: Some(1) });
    assert_eq!(queue.push_at(frame(tags::PREPARE, 1), 100, now), Queued::Dropped { told: None });
    assert_eq!(queue.push(frame(tags::START_VIEW, 900), 100), Queued::Waiting, "replaceable");
    assert_eq!(taken(&queue), [(tags::PREPARE, 500), (tags::START_VIEW, 900)]);
    let bound = 100 + 2 * HELD;
    assert_eq!(queue.push(frame(tags::PREPARE, 60), bound), Queued::Waiting);
    assert_eq!(queue.push(frame(tags::PREPARE, 40), bound), Queued::Waiting, "at the bound");
    assert_eq!(queue.push_at(frame(tags::PREPARE, 1), bound, now), Queued::Dropped { told: None }, "not told again soon");
    let later = now + TOLD_EVERY;
    assert_eq!(queue.push_at(frame(tags::PREPARE, 1), bound, later), Queued::Dropped { told: Some(3) }, "told with the count");
}

/// Verifies: [DESIGN] RULES.md D3303, D3928. Small frames that may not be
/// replaced count what holding each costs, `HELD`, against the bound with
/// their bytes, so a bound holds a few of them only. Taken, each gives its
/// cost back.
#[test]
fn a_small_frame_counts_what_holding_it_costs() {
    let queue = Queue::new(Arc::default());
    let bound = 3 * (1 + HELD);
    for _ in 0_u8..3 {
        assert_eq!(queue.push(frame(tags::PREPARE, 1), bound), Queued::Waiting);
    }
    assert_eq!(queue.push(frame(tags::PREPARE, 1), bound), Queued::Dropped { told: Some(1) });
    assert_eq!(taken(&queue).len(), 3);
    assert_eq!(queue.push(frame(tags::PREPARE, 1), bound), Queued::Waiting, "the cost given back");
}

/// Verifies: [DESIGN] RULES.md D3303, D3302. A frame sent to two members
/// is held once and counted once, until neither queue holds it. A queue let
/// go counts its frames no more. The bytes are counted in the budget as
/// `SENDS_RESERVATION`, from what waits when it is counted.
#[test]
fn a_frame_shared_by_two_queues_is_counted_once() {
    let sends: Arc<Sends> = Arc::default();
    let (one, two) = (Queue::new(Arc::clone(&sends)), Queue::new(Arc::clone(&sends)));
    let shared = frame(tags::START_VIEW, 300);
    one.push(Arc::clone(&shared), NO_BOUND);
    two.push(Arc::clone(&shared), NO_BOUND);
    assert_eq!(sends.bytes(), 300);
    let budget = MemoryBudget::new(DEFAULT_BUDGET);
    sends.count_in(&budget).unwrap();
    let listed = || budget.reservations().into_iter().find(|(what, _)| what == SENDS_RESERVATION).map(|(_, b)| b);
    assert_eq!(listed(), Some(300));
    assert_eq!(taken(&one).len(), 1);
    assert_eq!(sends.bytes(), 300, "the other queue holds it still");
    two.push(frame(tags::PREPARE, 20), NO_BOUND);
    assert_eq!(listed(), Some(320));
    drop(two);
    assert_eq!((sends.bytes(), listed()), (0, Some(0)), "a queue let go");
}

/// Verifies: [DESIGN] RULES.md D3303, D3921. Each link holds what one at
/// `LINK_RATE` carries between two heartbeats by default, 25,000,000 bytes
/// at the default tick, the bandwidth-delay product of a gigabit link over
/// a heartbeat, and REPLICATION.LINK_BYTES once given, whatever the
/// budget.
#[test]
fn each_link_holds_what_it_drains_between_heartbeats() {
    let sends = Sends::default();
    assert_eq!(sends.bound(), 25_000_000);
    assert_eq!(link_bytes_at(Duration::from_millis(10)), 2_500_000, "a tenth of the tick, a tenth of the bytes");
    sends.count_in(&MemoryBudget::new(1 << 20)).unwrap();
    assert_eq!(sends.bound(), 25_000_000, "the budget does not size it");
    sends.bound_links(1000);
    assert_eq!(sends.bound(), 1000);
}

/// Verifies: [DESIGN] RULES.md D3303. A frame put while the link waits for
/// one is taken at once.
#[test]
fn a_frame_put_is_taken_by_the_link_waiting() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    runtime.block_on(async {
        let queue = Queue::new(Arc::default());
        let waiting = Arc::clone(&queue);
        let taking = tokio::spawn(async move { waiting.next(Duration::from_secs(3600)).await });
        tokio::task::yield_now().await;
        queue.push(frame(tags::PREPARE, 3), NO_BOUND);
        assert_eq!(taking.await.unwrap().as_deref(), Some([tags::PREPARE, 0, 0].as_slice()));
    });
}
