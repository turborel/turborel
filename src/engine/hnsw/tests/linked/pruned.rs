//! Tests of a list pruned, as its log holds it (RULES.md D1584). A copy
//! holding the list before applies it, one holding the list after passes
//! over it, and one holding neither loses the stream and waits for a run of
//! the whole graph. A delta whose list is not the list its checks name is
//! refused.

use super::*;
use crate::engine::hnsw::pruned::{self, Found, PRUNED, check, found};
use crate::engine::linked::{Bytes, put_varint, step};

/// A graph of `n` nodes of two dimensions, node 0's list on layer 0 set
/// to `list`.
fn graph(n: u32, list: &[u32]) -> Graph {
    let mut graph = Graph::new(2, (4, 8), None);
    for i in 0..n {
        graph.push((u64::from(i), u64::from(i), 1), 0, &[f32::from(u16::try_from(i).unwrap()), 0.0]);
    }
    graph.set_links_kept(0, 0, list, None);
    graph
}

/// Applies `delta` to `graph`, giving what it found or the code refusing it.
fn apply_to(graph: &mut Graph, delta: &[u8]) -> std::result::Result<Found, Code> {
    let codec_of = |_: &[u8]| -> Result<Arc<dyn Codec>> { Err(SqlError::new(Code::Corrupt, "no codec")) };
    linked::apply(graph, delta, &codec_of).map_err(|e| e.code)
}

/// A pruned list of node 0 on layer 0, its kept count plus one `kept`,
/// pruning `before` to `after` by `bits`, taking in `taken`.
fn delta(kept: u64, (before, after): (&[u32], &[u32]), bits: u8, taken: &[(u64, u32)]) -> Vec<u8> {
    let mut d = vec![PRUNED, 0, 0];
    put_varint(&mut d, kept);
    put_varint(&mut d, u64::try_from(before.len()).unwrap());
    d.extend_from_slice(&check(before, None));
    d.extend_from_slice(&check(after, Some(usize::try_from(kept).unwrap().checked_sub(1))));
    d.push(bits);
    put_varint(&mut d, u64::try_from(taken.len()).unwrap());
    let mut last = 0_u32;
    for &(at, e) in taken {
        put_varint(&mut d, at);
        put_varint(&mut d, step(last, e));
        last = e;
    }
    d
}

/// Verifies: [DESIGN] RULES.md D1584. A held list is the list after if its
/// check with its count kept is the check after, the list before if its
/// length and its check are those before, and otherwise neither, each
/// condition deciding alone. The ids after with another count kept are
/// not the list after.
#[test]
fn a_held_list_is_after_before_or_neither() {
    let held = [1, 2, 3];
    let (now, was, other) = (check(&held, Some(None)), check(&held, None), check(&[7], None));
    assert_eq!(found((&held, None), (3, other, now)), Found::After, "its check is the check after");
    assert_eq!(found((&held, None), (3, was, other)), Found::Before, "its length and check are those before");
    assert_eq!(found((&held, None), (4, was, other)), Found::Neither, "its length is not");
    assert_eq!(found((&held, None), (3, other, other)), Found::Neither, "its check is not");
    assert_eq!(found((&held, Some(2)), (3, other, now)), Found::Neither, "its count kept is not");
}

/// Verifies: [DESIGN] RULES.md D1584. A list pruned in its order is logged
/// as a pruned list, which a copy holding the list before applies once and
/// then passes over, and which a copy holding another list leaves as it
/// is. A list whose kept ids changed their order, or that had none, is
/// logged whole.
#[test]
fn a_pruned_list_applies_once_over_the_list_before() {
    let before = [1, 2, 3, 4];
    let primary = graph(6, &[1, 3, 5]);
    let d = pruned::pruned(&primary, (0, 0), &before);
    assert_eq!(d.first(), Some(&PRUNED));
    let mut copy = graph(6, &before);
    assert_eq!(apply_to(&mut copy, &d), Ok(Found::Before));
    assert!(copy.links(0, 0).eq([1, 3, 5]));
    assert_eq!(apply_to(&mut copy, &d), Ok(Found::After));
    assert!(copy.links(0, 0).eq([1, 3, 5]));
    let mut other = graph(6, &[2, 1]);
    assert_eq!(apply_to(&mut other, &d), Ok(Found::Neither));
    assert!(other.links(0, 0).eq([2, 1]), "left as it is");
    let whole = |list: &[u32], was: &[u32]| pruned::pruned(&graph(6, list), (0, 0), was).first().copied();
    assert_eq!(whole(&[3, 1], &[1, 3]), Some(3), "out of order");
    assert_eq!(whole(&[1], &[]), Some(3), "none before");
}

/// Verifies: [DESIGN] RULES.md D1584. A pruned list over the list before
/// is refused as corrupt if the list it makes is not the list its check
/// after names, if its kept count is past that list, or if that list is
/// longer than its layer holds, each alone. A place past the list is
/// refused too.
#[test]
fn a_pruned_list_not_its_checks_is_refused() {
    let before = [1, 2, 3, 4];
    let made = [1, 3, 5];
    let ok = delta(3, (&before, &made), 0b0101, &[(2, 5)]);
    assert_eq!(apply_to(&mut graph(10, &before), &ok), Ok(Found::Before), "each condition false");
    let unchecked = delta(3, (&before, &[1, 3]), 0b0101, &[(2, 5)]);
    assert_eq!(apply_to(&mut graph(10, &before), &unchecked), Err(Code::Corrupt), "not its check after");
    let past = delta(5, (&before, &made), 0b0101, &[(2, 5)]);
    assert_eq!(apply_to(&mut graph(10, &before), &past), Err(Code::Corrupt), "its kept count past the list");
    let long = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    let taken: Vec<(u64, u32)> = (5..10).map(|e| (u64::from(e).saturating_sub(1), e)).collect();
    let over = delta(0, (&before, &long), 0b1111, &taken);
    assert_eq!(apply_to(&mut graph(10, &before), &over), Err(Code::Corrupt), "longer than its layer holds");
    let beyond = delta(0, (&before, &made), 0b0101, &[(3, 5)]);
    assert_eq!(apply_to(&mut graph(10, &before), &beyond), Err(Code::Corrupt), "a place past its list");
}

/// The kinds of the deltas of each run `kept` holds from the `from`th.
fn kinds(kept: &Kept, from: usize) -> Vec<u8> {
    let runs = kept.0.lock().unwrap();
    let mut kinds = Vec::new();
    for (_, run) in runs.iter().skip(from) {
        let mut b = Bytes::new(run);
        while !b.is_empty() {
            kinds.push(b.delta().unwrap().first().copied().unwrap());
        }
    }
    kinds
}

/// Verifies: [DESIGN] RULES.md D1584. A copy whose lists are not its
/// primary's loses the stream at the first pruned list of one: it applies
/// no more, its fingerprint is no longer its primary's, and it passes over
/// every run until one of the whole graph, after which it holds the
/// primary's graph again.
#[test]
fn a_copy_that_lost_the_stream_waits_for_a_whole_run() {
    let dims = 8;
    let flat = clustered(1_200, dims, 6, 131);
    let (built, kept) = logged(dims, None, 100_000);
    inserted(&built, &flat, dims, (0..400, 1));
    let (copy, _) = empty(dims, None, 100_000);
    applied(&copy, &kept);
    same(&built, &copy);
    {
        let graph = copy.inner.graph.read().unwrap();
        for id in 0..u32::try_from(graph.len()).unwrap() {
            graph.set_links_kept(id, 0, &[], None);
        }
    }
    let from = kept.0.lock().unwrap().len();
    inserted(&built, &flat, dims, (400..1_200, 1));
    assert!(kinds(&kept, from).contains(&PRUNED), "pruned lists logged");
    let told: Vec<Applied> = kept.0.lock().unwrap().iter().skip(from).map(|(first, run)| copy.apply_linked(*first, run).unwrap()).collect();
    assert_eq!(told.iter().filter(|a| **a == Applied::Lost).count(), 1, "lost once");
    assert!(copy.lost());
    assert_ne!(copy.fingerprint().unwrap(), built.fingerprint().unwrap());
    let sink: Arc<dyn LinkSink> = Arc::<Kept>::clone(&kept);
    let linked = kept.0.lock().unwrap().len();
    built.link_to(Some(sink), true).unwrap();
    inserted(&built, &flat, dims, (0..1, 1));
    for (first, run) in kept.0.lock().unwrap().iter().skip(linked) {
        assert_eq!(copy.apply_linked(*first, run).unwrap(), Applied::Taken);
    }
    assert!(!copy.lost());
    same(&built, &copy);
}
