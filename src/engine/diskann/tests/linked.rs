//! Tests of a DiskANN graph's deltas (RULES.md D1584). A copy that applies
//! the runs another copy logged holds that copy's graph exactly: each
//! node's record, the codes, the row map, the medoid and the allocation,
//! whether the inserts ran on one thread or four, with removes, a whole
//! load, a codebook trained and a consolidation among them.

use std::sync::Mutex;

use super::*;
use crate::engine::linked::LinkSink;

/// A sink that keeps each run it is handed.
#[derive(Default)]
struct Kept(Mutex<Vec<(u64, Vec<u8>)>>);

impl LinkSink for Kept {
    fn take(&self, first: u64, deltas: &[u8]) -> Result<()> {
        lock_builtin(&self.0).push((first, deltas.to_vec()));
        Ok(())
    }
}

/// An empty index of `dims` and degree 16, with the test PQ if `pq`.
fn empty(dims: u32, pq: bool) -> DiskAnn {
    let (pool, file, budget) = pool();
    DiskAnn::create(pool, file, layout(dims, 16), (tuning(), plugins(pq)), budget).unwrap()
}

/// An empty index linked to a sink that keeps its runs, and the sink.
fn logged(dims: u32, pq: bool) -> (DiskAnn, Arc<Kept>) {
    let index = empty(dims, pq);
    let kept = Arc::new(Kept::default());
    let sink: Arc<dyn LinkSink> = Arc::<Kept>::clone(&kept);
    index.link_to(Some(sink), false).unwrap();
    (index, kept)
}

/// A copy following, every run `kept` holds applied in order.
fn copied(dims: u32, pq: bool, kept: &Kept) -> DiskAnn {
    let copy = empty(dims, pq);
    copy.follow(true);
    for (first, run) in kept.0.lock().unwrap().iter() {
        copy.apply_linked(*first, run).unwrap();
    }
    copy
}

/// Asserts `a` and `b` hold the same graph: each node's record, the codes,
/// the medoid, the allocation, and each row the row map finds.
fn same(a: &DiskAnn, b: &DiskAnn, points: &[Vec<f32>]) {
    let (ca, cb) = (a.counts(), b.counts());
    assert_eq!((ca.live, ca.dead, ca.allocated), (cb.live, cb.dead, cb.allocated), "counts");
    assert_eq!(a.inner.medoid.load(Ordering::Acquire), b.inner.medoid.load(Ordering::Acquire), "medoid");
    assert_eq!(lock_builtin(&a.inner.alloc).free, lock_builtin(&b.inner.alloc).free, "free list");
    let (mut ra, mut rb) = (Vec::new(), Vec::new());
    for id in 0..ca.allocated {
        a.record_bytes(id, &mut ra).unwrap();
        b.record_bytes(id, &mut rb).unwrap();
        assert_eq!(ra, rb, "record of {id}");
    }
    assert_eq!(read(&a.inner.book).unwrap().bytes, read(&b.inner.book).unwrap().bytes, "codes");
    for p in points {
        assert_eq!(a.rows(p).unwrap(), b.rows(p).unwrap(), "rows");
    }
    assert_eq!(a.fingerprint().unwrap(), b.fingerprint().unwrap());
    assert_eq!(a.structure_seq(), b.structure_seq());
}

/// Inserts `points` from `at`, rows numbered by place, on `threads`
/// threads, each taking every `threads`th.
fn inserted(index: &DiskAnn, points: &[Vec<f32>], (at, threads): (usize, usize)) {
    std::thread::scope(|scope| {
        for t in 0..threads {
            scope.spawn(move || {
                for (i, p) in points.iter().enumerate().skip(at).skip(t).step_by(threads) {
                    index.insert(p, u64::try_from(i).unwrap()).unwrap();
                }
            });
        }
    });
}

/// Verifies: [DESIGN] RULES.md D1584. The graph of inserts on one thread,
/// with rows removed and one inserted again, is the graph a copy applying
/// its runs holds, record for record.
#[test]
fn a_copy_applying_the_runs_holds_the_graph_of_one_thread() {
    let points = clustered(300, 8, 5, 131);
    let (built, kept) = logged(8, false);
    inserted(&built, &points, (0, 1));
    for (i, p) in points.iter().enumerate().step_by(5) {
        built.remove(p, u64::try_from(i).unwrap()).unwrap();
    }
    built.insert(&points[0], 0).unwrap();
    same(&built, &copied(8, false, &kept), &points);
}

/// Verifies: [DESIGN] RULES.md D1584, D1565. The graph of inserts on four
/// threads at once, their back edges written beside one another, is the
/// graph a copy applying its runs in order holds. Each record's deltas
/// were pushed under its page's latch, in the order it was written.
#[test]
fn a_copy_applying_the_runs_holds_the_graph_of_four_threads() {
    let points = clustered(800, 8, 8, 137);
    let (built, kept) = logged(8, false);
    inserted(&built, &points, (0, 4));
    same(&built, &copied(8, false, &kept), &points);
}

/// Verifies: [DESIGN] RULES.md D1584. A whole load reaches a copy as the
/// run of the whole graph logged once it is built, and the codebook trained and a
/// consolidation after inserts and removes reach it as deltas too. The
/// copy applying them holds the same graph and codes, and its own
/// maintenance changes none of it.
#[test]
fn a_load_training_and_consolidation_reach_a_copy() {
    let points = clustered(900, 16, 8, 139);
    // Linked once built, as CREATE INDEX links it.
    let built = empty(16, true);
    let kept = Arc::new(Kept::default());
    built.load(&mut points.iter().take(600).cloned().zip(0_u64..).map(Ok)).unwrap();
    let sink: Arc<dyn LinkSink> = Arc::<Kept>::clone(&kept);
    built.link_to(Some(sink), true).unwrap();
    inserted(&built, &points, (600, 4));
    for (i, p) in points.iter().enumerate().skip(1).step_by(3) {
        built.remove(p, u64::try_from(i).unwrap()).unwrap();
    }
    for _ in 0..4_u32 {
        built.maintain().unwrap();
    }
    assert_eq!(built.counts().dead, 0, "consolidated");
    let copy = copied(16, true, &kept);
    same(&built, &copy, &points);
    assert_eq!((built.whole_run(), copy.whole_run()), (None, Some(true)), "a run of the whole ended");
    copy.maintain().unwrap();
    same(&built, &copy, &points);
}

/// Verifies: [DESIGN] RULES.md D1584 (MC/DC of `apply_linked`'s skip). A
/// run past the copy's next delta is refused, a run applied again is
/// passed over, and the copy reopened from its pages keeps its sequence.
#[test]
fn runs_are_applied_once_and_never_past_a_gap() {
    let points = clustered(40, 4, 2, 149);
    let (built, kept) = logged(4, false);
    inserted(&built, &points, (0, 1));
    let runs = kept.0.lock().unwrap().clone();
    let copy = empty(4, false);
    copy.follow(true);
    let (at, last) = runs.last().unwrap();
    assert_eq!(copy.apply_linked(*at, last).err().map(|e| e.code), Some(Code::Corrupt), "a gap");
    for (first, run) in &runs {
        copy.apply_linked(*first, run).unwrap();
        copy.apply_linked(*first, run).unwrap();
    }
    same(&built, &copy, &points);
    let again = DiskAnn::open(
        Arc::clone(&copy.inner.pool),
        copy.inner.file,
        copy.meta(),
        (tuning(), plugins(false)),
        Arc::clone(&copy.inner.budget),
    )
    .unwrap();
    assert_eq!(again.structure_seq(), built.structure_seq());
}

/// Verifies: [DESIGN] RULES.md D1584. A delta of no known kind, one cut
/// short, and one longer than its kind are refused as corrupt.
#[test]
fn malformed_deltas_are_refused() {
    let index = empty(4, false);
    let run = |delta: &[u8]| {
        let mut run = vec![u8::try_from(delta.len()).unwrap()];
        run.extend_from_slice(delta);
        index.apply_linked(index.structure_seq().checked_add(1).unwrap(), &run).err().map(|e| e.code)
    };
    assert_eq!(run(&[9]), Some(Code::Corrupt), "no known kind");
    assert_eq!(run(&[2, 0]), Some(Code::Corrupt), "cut short");
    assert_eq!(run(&[5, 0, 0, 0, 0, 0, 0]), Some(Code::Corrupt), "longer than its kind");
    assert_eq!(run(&[8, 0]), Some(Code::Corrupt), "an end longer than its kind");
    assert_eq!(index.whole_run(), None, "no run of the whole applied");
}
