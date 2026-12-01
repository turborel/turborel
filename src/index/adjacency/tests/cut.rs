//! An adjacency index's searches cut into parts (RULES.md D1576), each of
//! every probe it answers, against its search alone and against a copy
//! filled in another order, which another member of a replica group may
//! hold, cut where the first was.

use super::*;
use crate::index::cut_check::{alike, covering};
use crate::index::{ColumnComparison, Probe};
use crate::value::CompOp;

/// Two indexes of `method` holding the same seeded random edges, the
/// second written in the reverse order and with edges written and taken
/// back between, so its tree's shape differs.
fn copies(method: &AdjacencyMethod, kept: Kept) -> (Arc<dyn Index>, Arc<dyn Index>) {
    let (first, second) = (index(method, kept), index(method, kept));
    let mut state = 11_u64;
    let edges: Vec<_> = (0..3_000_u32).map(|_| random_edge(&mut state, 80, 5_000)).collect();
    let (mut a, mut b) = (Model::default(), Model::default());
    for e in &edges {
        a.insert(&first, *e);
    }
    for (at, e) in edges.iter().rev().enumerate() {
        b.insert(&second, *e);
        if at % 7 == 0 {
            b.insert(&second, (1_000, 1_000, 0, 9_999));
            b.remove(&second, (1_000, 1_000, 0, 9_999));
        }
    }
    let (first, second): (Arc<dyn Index>, Arc<dyn Index>) = (first, second);
    (first, second)
}

/// The probes the method answers, each of every entry, of a vertex's
/// forward list, of a prefix and of the destination's equality.
fn probes() -> Vec<Probe> {
    let column = |column: usize, v: i128| ColumnComparison { column, op: CompOp::Eq, value: n(v) };
    vec![
        Probe::All,
        Probe::Compare { op: CompOp::Eq, value: n(7) },
        Probe::Prefix { equal: vec![n(7), n(3)], then: None },
        Probe::Columns(vec![column(1, 9)]),
        Probe::Columns(vec![column(2, 1)]),
    ]
}

/// Verifies: [DESIGN] RULES.md D1576, D1508. Every probe's search cut into
/// up to 1, 4 and 16 parts gives its entries, each once, and a copy filled
/// in the reverse order cut where the first was gives the same entries
/// part by part, of an index keeping both directions and one keeping
/// reverse entries alone. A read of every entry is cut into several
/// parts. A vertex's list is the tree's in parts after maintenance has
/// compacted it, as the search reads it of the compacted adjacency.
#[test]
fn an_adjacency_search_is_cut_into_the_same_parts_on_either_copy() {
    for kept in [Kept::Both, Kept::In] {
        let method = method(Some(1_usize << 30_u32));
        let (first, second) = copies(&method, kept);
        for probe in probes() {
            for most in [1, 4, 16] {
                alike(&first, &second, &probe, most);
            }
        }
        assert!(alike(&first, &second, &Probe::All, 16) > 4, "every entry in many parts");
        assert!(first.maintenance_due() && first.maintain().unwrap(), "compacted");
        assert!(second.maintenance_due() && second.maintain().unwrap(), "compacted");
        for probe in probes() {
            alike(&first, &second, &probe, 4);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1576. An empty index is one empty part; an
/// equality with null reads none in one part; cuts not ascending are
/// refused; a probe it does not answer is not cut.
#[test]
fn an_adjacency_index_cuts_its_boundaries() {
    let method = method(None);
    let empty: Arc<dyn Index> = index(&method, Kept::Both);
    let (cuts, parts) = covering(&empty, &Probe::All, 4);
    assert!(cuts.is_empty() && parts == vec![Vec::new()], "{cuts:?} {parts:?}");
    let (_, none) = covering(&empty, &Probe::Compare { op: CompOp::Eq, value: Value::Null }, 4);
    assert_eq!(none, vec![Vec::new()]);
    let backwards = vec![vec![2_u8], vec![1_u8]];
    assert!(Arc::clone(&empty).ranges_at(&Probe::All, &backwards).is_none());
    let range = Probe::Range { equal: Vec::new(), low: Box::new((CompOp::Gt, n(1))), high: Box::new((CompOp::Lt, n(5))) };
    assert!(empty.cuts(&range, 4).is_none());
}

/// Verifies: [DESIGN] RULES.md D1570, D1576. A populated adjacency index,
/// of both directions and of reverse entries alone, cuts a probe of each
/// kind exactly when its method says before the read that it does, every
/// entry, comparisons of columns and equalities of first columns alone.
#[test]
fn an_adjacency_index_cuts_each_kind_of_probe_as_its_method_says() {
    for kept in [Kept::Both, Kept::In] {
        let (index, _) = copies(&method(Some(1_usize << 30_u32)), kept);
        let probes = crate::index::cut_check::every_kind(&n(7), vec![crate::index::cut_check::any_call()]);
        let cut = crate::index::cut_check::agrees(&index, crate::index::ADJACENCY_METHOD, &probes);
        assert_eq!(cut, 6, "{kept:?}: every entry, two of columns, an equality and two prefixes");
    }
}

/// Verifies: [DESIGN] RULES.md R-TEST-8, D1570, D1576. MC/DC of
/// `cut_probe` of a comparison and of a prefix's next column, `op == Eq`.
/// Each is cut by `=` and not by another operator, and a prefix of no
/// next column is cut.
#[test]
fn an_adjacency_probe_is_cut_by_its_operator() {
    let cut = super::super::read::cut_probe;
    assert!(cut(&Probe::Compare { op: CompOp::Eq, value: n(1) }) && !cut(&Probe::Compare { op: CompOp::Lt, value: n(1) }));
    let prefix = |then| Probe::Prefix { equal: vec![n(1)], then };
    assert!(cut(&prefix(Some((CompOp::Eq, n(2))))) && !cut(&prefix(Some((CompOp::Ge, n(2))))) && cut(&prefix(None)));
}
