//! An inverted index's search cut into parts by row (RULES.md D1579,
//! D1581). The parts' candidates are the whole search's, each once, the
//! best of them the whole's best, and a copy filled in another order, its
//! blocks bounded otherwise, cut where the first was cut has the same
//! candidates part by part.

use super::nearest::{DIMS, asked, column, query};
use super::*;
use crate::index::FilterHint;
use crate::index::sparse::cut::rows_of;
use crate::vector::{Layout as VectorLayout, value_of};

/// An index of 3,000 rows, each holding two dimensions of weights its row
/// gives, filled in `order`.
fn filled(order: impl Iterator<Item = u16>) -> (SparseMethod, Arc<dyn Index>) {
    let method = SparseMethod::in_memory();
    let index: Arc<dyn Index> = Arc::from(method.create(&[column(Some(DIMS), VectorLayout::Sparse)]).unwrap());
    for row in order {
        let vector =
            sparse(&[(u32::from(row % 13), f32::from((row % 7).saturating_add(1))), (u32::from((row % 5).saturating_add(20)), 1.0)]);
        index.insert(key(&vector), u64::from(row)).unwrap();
    }
    (method, index)
}

/// The search of dimensions 3 and 21 for the first `first` rows.
fn of_first(first: usize) -> NearestQuery {
    query("DOT", value_of(sparse(&[(3, 1.0), (21, 0.5)]).image()), asked(first, None, FilterHint::None))
}

/// The candidates of `q`, whole if `part` is none, sorted by distance and
/// then row.
fn candidates(index: &Arc<dyn Index>, q: &NearestQuery, part: Option<(&[Vec<u8>], usize)>) -> Vec<(f64, RowId)> {
    let budget = MemoryBudget::new(usize::MAX);
    let entries = match part {
        Some(part) => Arc::clone(index).nearest_part(q, &budget, None, part),
        None => Arc::clone(index).approximate(q, &budget, None),
    };
    let mut out: Vec<(f64, RowId)> = entries.unwrap().unwrap().map(|e| e.map(|(d, _, r)| (d, r)).unwrap()).collect();
    out.sort_by(by_distance);
    out
}

/// Two candidates' order, by distance and then row.
fn by_distance(a: &(f64, RowId), b: &(f64, RowId)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
}

/// Verifies: [DESIGN] RULES.md D1508, D1579, D1581. Cut into up to 8
/// parts, a search asking every row gives in its parts the whole's
/// candidates, each once, each part's within its rows. Asking 10, the best
/// 10 of the parts' candidates are the whole's 10. A copy filled backward
/// cut at the first's cuts gives each part the same candidates.
#[test]
fn a_search_cut_by_row_holds_the_whole_and_matches_a_copy() {
    let ((_kept, forward), (_also, backward)) = (filled(0..3_000), filled((0..3_000).rev()));
    for first in [5_000, 10] {
        let q = of_first(first);
        let cuts = forward.nearest_cuts(&q, 8).unwrap();
        assert!((1..8).contains(&cuts.len()), "cut into several parts, {cuts:?}");
        let mut all = Vec::new();
        for n in 0..=cuts.len() {
            let part = candidates(&forward, &q, Some((&cuts, n)));
            let (low, high) = rows_of(&cuts, n).unwrap();
            assert!(part.iter().all(|&(_, row)| (low..=high).contains(&row)), "part {n} within its rows");
            assert_eq!(part, candidates(&backward, &q, Some((&cuts, n))), "part {n} alike on the copy");
            all.extend(part);
        }
        all.sort_by(by_distance);
        let whole = candidates(&forward, &q, None);
        if first > 3_000 {
            assert_eq!(all, whole, "the parts hold the whole's candidates, each once");
        } else {
            assert_eq!(all.get(..first), whole.get(..first), "the best of the parts' are the whole's");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1581. Of the rows of a part, each
/// condition of `rows_of` decides alone (MC/DC): a cut not 8 bytes, cuts
/// not ascending, and a part past the last each give none; otherwise the
/// first part starts at row 0, a later one past the cut before it, and the
/// last ends at the greatest row. A query of dimensions the index holds
/// none of is cut into one part. A query the index does not serve, not of
/// DOT, gives no cuts.
#[test]
fn a_parts_rows_follow_its_cuts_and_bad_cuts_or_queries_give_none() {
    let cut = |n: u64| n.to_be_bytes().to_vec();
    let cuts = [cut(10), cut(20)];
    assert_eq!(rows_of(&cuts, 0), Some((0, 10)));
    assert_eq!(rows_of(&cuts, 1), Some((11, 20)));
    assert_eq!(rows_of(&cuts, 2), Some((21, RowId::MAX)));
    assert_eq!(rows_of(&cuts, 3), None, "no part past the last");
    assert_eq!(rows_of(&[cut(20), cut(10)], 0), None, "cuts not ascending");
    assert_eq!(rows_of(&[cut(10), cut(10)], 0), None, "cuts equal");
    assert_eq!(rows_of(&[vec![1, 2]], 0), None, "a cut not a row id");
    let (_kept, index) = filled(0..100);
    let none = query("DOT", value_of(sparse(&[(90, 1.0)]).image()), asked(3, None, FilterHint::None));
    assert_eq!(index.nearest_cuts(&none, 8), Some(Vec::new()));
    assert_eq!(index.nearest_cuts(&query("L2", value_of(sparse(&[(3, 1.0)]).image()), asked(3, None, FilterHint::None)), 8), None);
    let one = index.nearest_cuts(&of_first(3), 1).unwrap();
    assert!(one.is_empty(), "asked one part, it cuts nowhere");
}
