//! Tests of an HNSW graph's deltas (RULES.md D1584). A copy that applies
//! the runs another copy logged holds that copy's graph exactly: each
//! node, count, list and kept count, and the entry, whether the inserts
//! ran on one thread or four, with removes, maintenance and a quantizer
//! trained among them, and over an image it wrote partway.

use std::sync::Mutex;

use super::*;
use crate::engine::hnsw::graph::Graph;
use crate::engine::hnsw::linked::{self, LinkSink};
use crate::engine::linked::Applied;

mod pruned;

/// A sink that keeps each run it is handed.
#[derive(Default)]
struct Kept(Mutex<Vec<(u64, Vec<u8>)>>);

impl LinkSink for Kept {
    fn take(&self, first: u64, deltas: &[u8]) -> Result<()> {
        crate::sync::lock_builtin(&self.0).push((first, deltas.to_vec()));
        Ok(())
    }
}

/// An empty index of `dims`, quantized by `quantizer`, trained at `train`
/// rows, and its budget.
fn empty(dims: usize, quantizer: Option<Arc<dyn Quantizer>>, train: usize) -> (Hnsw, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &Config { train_rows: train, ..config(dims) }, (euclidean(), quantizer), &budget).unwrap();
    (hnsw, budget)
}

/// An index linked to a sink that keeps its runs, and the sink.
fn logged(dims: usize, quantizer: Option<Arc<dyn Quantizer>>, train: usize) -> (Hnsw, Arc<Kept>) {
    let (hnsw, _) = empty(dims, quantizer, train);
    let kept = Arc::new(Kept::default());
    let sink: Arc<dyn LinkSink> = Arc::<Kept>::clone(&kept);
    hnsw.link_to(Some(sink), false).unwrap();
    (hnsw, kept)
}

/// Applies each run `kept` holds to `copy`, in order.
fn applied(copy: &Hnsw, kept: &Kept) {
    for (first, run) in kept.0.lock().unwrap().iter() {
        assert_eq!(copy.apply_linked(*first, run).unwrap(), Applied::Taken);
    }
}

/// Asserts `a` and `b` hold the same graph: each node's row, hash, count,
/// layer, words, lists and kept counts, and the entry and top layer.
fn same(a: &Hnsw, b: &Hnsw) {
    let (ga, gb) = (a.inner.graph.read().unwrap(), b.inner.graph.read().unwrap());
    assert_eq!(ga.len(), gb.len(), "nodes");
    assert_eq!((ga.entry(), ga.top()), (gb.entry(), gb.top()), "entry");
    assert_eq!(ga.code_bytes(), gb.code_bytes(), "codes");
    let mut fa = vec![0.0_f32; ga.dims];
    let mut fb = vec![0.0_f32; gb.dims];
    let (mut ca, mut cb) = (Vec::new(), Vec::new());
    for id in 0..u32::try_from(ga.len()).unwrap() {
        assert_eq!((ga.row(id), ga.hash(id), ga.count_of(id), ga.level(id)), (gb.row(id), gb.hash(id), gb.count_of(id), gb.level(id)));
        assert_eq!(ga.code(id), gb.code(id), "code of {id}");
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(ga.vector(id, (&mut ca, &mut fa))), bits(gb.vector(id, (&mut cb, &mut fb))), "vector of {id}");
        for level in 0..=ga.level(id).unwrap() {
            assert!(ga.links(id, level).eq(gb.links(id, level)), "list of {id} on {level}");
            assert_eq!(ga.kept(id, level), gb.kept(id, level), "kept of {id} on {level}");
        }
    }
    drop((ga, gb));
    assert_eq!(a.fingerprint().unwrap(), b.fingerprint().unwrap());
    assert_eq!(a.structure_seq(), b.structure_seq());
}

/// Inserts rows `rows` of `flat` into `hnsw` on `threads` threads, each
/// taking every `threads`th.
fn inserted(hnsw: &Hnsw, flat: &[f32], dims: usize, (rows, threads): (std::ops::Range<usize>, usize)) {
    std::thread::scope(|scope| {
        for t in 0..threads {
            let rows = rows.clone();
            scope.spawn(move || {
                for i in rows.skip(t).step_by(threads) {
                    hnsw.insert(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
                }
            });
        }
    });
}

/// Verifies: [DESIGN] RULES.md D1584. The graph of inserts on one thread,
/// and of rows removed and inserted again, is the graph a copy applying
/// its runs holds, node for node and list for list, and so is a copy
/// opened again from its pages.
#[test]
fn a_copy_applying_the_runs_holds_the_graph_of_one_thread() {
    let dims = 8;
    let flat = clustered(600, dims, 6, 107);
    let (built, kept) = logged(dims, None, 1_000);
    inserted(&built, &flat, dims, (0..600, 1));
    for i in (0..600).step_by(7) {
        built.remove(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
    }
    built.insert(flat.chunks_exact(dims).next().unwrap(), row(0)).unwrap();
    let (copy, budget) = empty(dims, None, 1_000);
    applied(&copy, &kept);
    same(&built, &copy);
    let (pool, file) = log::pages(&copy);
    let again = Hnsw::open(pool, (file, copy.meta()), &config(dims), (euclidean(), None), &budget).unwrap();
    same(&built, &again);
}

/// Verifies: [DESIGN] RULES.md D1584, D1567. The graph of inserts on four
/// threads at once, their back edges written beside one another, is the
/// graph a copy applying its runs in order holds. Each list's deltas were
/// pushed under its node's lock, so they come in the order the lists were
/// written.
#[test]
fn a_copy_applying_the_runs_holds_the_graph_of_four_threads() {
    let dims = 8;
    let flat = clustered(2_000, dims, 10, 109);
    let (built, kept) = logged(dims, None, 100_000);
    inserted(&built, &flat, dims, (0..2_000, 4));
    let (copy, _) = empty(dims, None, 100_000);
    applied(&copy, &kept);
    same(&built, &copy);
}

/// Verifies: [DESIGN] RULES.md D1584. Maintenance's work reaches a copy as
/// deltas: the codec trained, each list repaired, and the graph compacted.
/// The copy applying them holds the graph maintenance swapped in, and
/// trains and repairs nothing of its own.
#[test]
fn maintenance_reaches_a_copy_as_deltas() {
    let dims = 16;
    let flat = clustered(1_500, dims, 10, 113);
    let quantizer: Arc<dyn Quantizer> = Arc::new(Sq8);
    let (built, kept) = logged(dims, Some(Arc::clone(&quantizer)), 1_000);
    inserted(&built, &flat, dims, (0..1_200, 4));
    assert!(built.maintain().unwrap());
    assert!(built.quantized().unwrap(), "trained");
    for i in (0..1_200).step_by(3) {
        built.remove(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
    }
    assert!(built.maintain().unwrap());
    assert_eq!(built.counts().unwrap().1, 0, "compacted");
    inserted(&built, &flat, dims, (1_200..1_500, 4));
    let (copy, _) = empty(dims, Some(quantizer), 1_000);
    copy.follow(true);
    applied(&copy, &kept);
    same(&built, &copy);
    assert!(!copy.maintenance_due() || copy.maintain().unwrap());
    same(&built, &copy);
}

/// Verifies: [DESIGN] RULES.md D1584. A whole load reaches a copy as the
/// run of the whole graph logged once it is built, taken over whatever the
/// copy held, and a copy opened from an image it wrote partway passes over
/// the runs it holds and applies the rest.
#[test]
fn a_load_and_an_image_written_partway_reach_a_copy() {
    let dims = 8;
    let flat = clustered(900, dims, 8, 127);
    // Linked once built, as CREATE INDEX links it.
    let (built, _) = empty(dims, None, 100_000);
    let kept = Arc::new(Kept::default());
    let mut entries = flat.chunks_exact(dims).take(500).enumerate().map(|(i, v)| Ok((v.to_vec(), row(i))));
    built.load(&mut entries).unwrap();
    let sink: Arc<dyn LinkSink> = Arc::<Kept>::clone(&kept);
    built.link_to(Some(sink), true).unwrap();
    inserted(&built, &flat, dims, (500..700, 2));
    let (copy, budget) = empty(dims, None, 100_000);
    copy.insert(flat.chunks_exact(dims).nth(899).unwrap(), row(9_999)).unwrap();
    applied(&copy, &kept);
    copy.save().unwrap();
    inserted(&built, &flat, dims, (700..900, 2));
    let (pool, file) = log::pages(&copy);
    let again = Hnsw::open(pool, (file, copy.meta()), &config(dims), (euclidean(), None), &budget).unwrap();
    applied(&again, &kept);
    same(&built, &again);
}

/// Verifies: [DESIGN] RULES.md D1584 (MC/DC of `noted`). A copy that
/// applied no run of the whole graph tells of none, one that applied a run
/// of it to its end tells it ended, and one that applied only its first
/// deltas, as a crash cut it, tells it did not.
#[test]
fn a_copy_tells_a_whole_run_cut_from_one_ended() {
    let dims = 4;
    let (built, _) = empty(dims, None, 1_000);
    for i in 0..20_u16 {
        built.insert(&[f32::from(i), 1.0, 0.0, 0.0], row(usize::from(i))).unwrap();
    }
    let kept = Arc::new(Kept::default());
    let sink: Arc<dyn LinkSink> = Arc::<Kept>::clone(&kept);
    built.link_to(Some(sink), true).unwrap();
    assert_eq!(built.whole_run(), None, "the primary's");
    let (first, run) = kept.0.lock().unwrap().first().cloned().unwrap();
    let (whole, _) = empty(dims, None, 1_000);
    whole.apply_linked(first, &run).unwrap();
    assert_eq!(whole.whole_run(), Some(true), "ended");
    let mut b = crate::engine::linked::Bytes::new(&run);
    for _ in 0..5_u8 {
        b.delta().unwrap();
    }
    let cut = &run[..run.len() - b.rest().len()];
    let (part, _) = empty(dims, None, 1_000);
    part.apply_linked(first, cut).unwrap();
    assert_eq!(part.whole_run(), Some(false), "cut");
}

/// Verifies: [DESIGN] RULES.md D1584 (MC/DC of `past_gap`). A run from the
/// copy's next delta or before it is applied, one past a gap after a run
/// of the whole cut has lost the stream, and one past a gap after a run
/// ended, or with none, is refused.
#[test]
fn a_gap_after_a_whole_run_cut_loses_the_stream() {
    use crate::engine::linked::past_gap;
    assert_eq!(past_gap(3, 2, Some(false)).unwrap(), None, "no gap");
    assert_eq!(past_gap(5, 2, Some(false)).unwrap(), Some(Applied::Lost), "a gap after a run cut");
    assert_eq!(past_gap(5, 2, Some(true)).err().map(|e| e.code), Some(Code::Corrupt), "a gap after a run ended");
    assert_eq!(past_gap(5, 2, None).err().map(|e| e.code), Some(Code::Corrupt), "a gap with no run");
}

/// Verifies: [DESIGN] RULES.md D1584 (MC/DC of `apply_linked`'s skip). A
/// run that begins past the copy's next delta is refused, one it holds in
/// whole is passed over, and one it holds in part applies its rest.
#[test]
fn runs_are_applied_once_and_never_past_a_gap() {
    let dims = 4;
    let (built, kept) = logged(dims, None, 1_000);
    for i in 0..3_u16 {
        built.insert(&[f32::from(i), 1.0, 0.0, 0.0], row(usize::from(i))).unwrap();
    }
    let runs = kept.0.lock().unwrap().clone();
    let (copy, _) = empty(dims, None, 1_000);
    let (_, last) = runs.last().unwrap();
    assert_eq!(copy.apply_linked(runs.last().unwrap().0, last).err().map(|e| e.code), Some(Code::Corrupt), "a gap");
    for (first, run) in &runs {
        copy.apply_linked(*first, run).unwrap();
        copy.apply_linked(*first, run).unwrap();
    }
    same(&built, &copy);
}

/// Verifies: [DESIGN] RULES.md D1584. A delta of no known kind, one cut
/// short or longer than its kind, a node out of order, and a list naming a
/// node the graph lacks are each refused as corrupt.
#[test]
fn malformed_deltas_are_refused() {
    let mut graph = Graph::new(2, (4, 8), None);
    let codec_of = |_: &[u8]| -> Result<Arc<dyn Codec>> { Err(SqlError::new(Code::Corrupt, "no codec")) };
    let corrupt = |g: &mut Graph, delta: &[u8]| linked::apply(g, delta, &codec_of).err().map(|e| e.code);
    assert_eq!(corrupt(&mut graph, &[11]), Some(Code::Corrupt), "no known kind");
    assert_eq!(corrupt(&mut graph, &[10, 0]), Some(Code::Corrupt), "an end longer than its kind");
    assert_eq!(corrupt(&mut graph, &[]), Some(Code::Corrupt), "empty");
    assert_eq!(corrupt(&mut graph, &[1, 1, 0]), Some(Code::Corrupt), "cut short");
    let mut node = vec![1, 1, 7];
    node.extend_from_slice(&0_u64.to_le_bytes());
    node.extend_from_slice(&[1, 0]);
    node.extend_from_slice(&[0; 8]);
    assert_eq!(corrupt(&mut graph, &node), Some(Code::Corrupt), "a node out of order");
    node[1] = 0;
    linked::apply(&mut graph, &node, &codec_of).unwrap();
    assert_eq!(corrupt(&mut graph, &[3, 0, 0, 0, 1, 4]), Some(Code::Corrupt), "a list naming no node");
    assert_eq!(corrupt(&mut graph, &[2, 0, 1, 0]), Some(Code::Corrupt), "longer than its kind");
}
