//! \[DESIGN\] The cost of a range join (RULES.md D580), in rows of a scan
//! as the cost model's (`physical/cost.rs`). Each row of either operand is
//! read and its values computed, as a hash join's are hashed. The sorted
//! operand is sorted. Each row of the other makes two binary searches, each
//! a comparison for each halving of the sorted rows. A pruning comparison
//! costs as many again for each pair found, the tree descended to it. Each
//! pair the search finds is judged, as a hash join's matches are counted
//! (`physical/join.rs`). A nested loop instead judges every pair.

use crate::physical::CostModel;
use crate::physical::cost::HASH_ROW;

/// The binary searches each searching row makes, one for each bound.
const SEARCHES: f64 = 2.0;

/// The cost of a range join whose operands give `probe` searching rows and
/// `build` sorted ones, the search finding `candidates` pairs, at least
/// the `est` it keeps, through a tree if `pruned`.
pub(in crate::physical) fn range_cost(cost: &CostModel, (probe, build): (f64, f64), (candidates, est): (f64, f64), pruned: bool) -> f64 {
    let (probe, build) = (probe.max(0.0), build.max(0.0));
    let height = (build + 1.0).log2() * cost.sort_compare;
    let found = candidates.max(est);
    let descended = if pruned { (found + probe) * height } else { 0.0_f64 };
    HASH_ROW * (probe + build) + cost.sort(build) + probe * SEARCHES * height + descended + found
}
