//! \[DESIGN\] What a grouping's exchange costs (RULES.md D355, D356). A
//! grouping or DISTINCT run in parallel groups each morsel apart, hands its
//! groups to the partitions, and merges each partition's anew
//! (`exec/parallel/grouped.rs`). A morsel of `m` rows of `G` groups, each
//! as likely, holds `G (1 - (1 - 1/G)^m)` of them, as Cardenas, "Analysis
//! and Performance of Inverted Data Base Structures" (1975), counts the
//! blocks a query touches (`physical/cardinality/groups.rs`), `G` the
//! groups the optimizer estimates (RULES.md D372) where the statistics
//! count its columns, so the part's `M` morsels hand over that many
//! pieces each. Its threads share the rows and the work of the pieces, each
//! costing `PIECE_WORKED` rows grouped. But a piece's vectors move through
//! the memory every thread shares as they are handed over and merged,
//! which costs `PIECE_MOVED` rows grouped whatever the threads. And the
//! statement's thread merges the partitions' groups in the order of their
//! first rows, each costing `GROUP_ORDERED`. The part stays serial if that
//! costs as much as the rows' grouping alone. Of many groups on few
//! threads, each morsel grouped barely shrinks.

use super::super::Plan;
use super::super::cardinality::cardenas;
use crate::db::State;
use crate::logical::Expr;
use crate::physical::Seen;
use crate::stats::parts::count;

/// \[DESIGN\] What a piece costs its thread, in rows grouped. Its group is
/// made in its morsel's table, found again by the hash it came with in its
/// partition's, its states added slot to slot, and taken up again by each
/// wave after (`exec/parallel/grouped/waves.rs`). A grouping with set
/// functions measures at most a row and a half, and DISTINCT at less.
const PIECE_WORKED: f64 = 1.5_f64;

/// \[DESIGN\] What a piece's vectors cost moving through the memory the
/// threads share, in rows grouped. They are written by one thread and read
/// by another in order, as columns, none of it allocated a piece at a time.
const PIECE_MOVED: f64 = 0.1_f64;

/// \[DESIGN\] What a group costs the statement's thread, in rows grouped.
/// It is taken from the heap of the partitions' groups by their first
/// rows, and given, each partition having ordered its own.
const GROUP_ORDERED: f64 = 0.4_f64;

/// A count as a float, never a bound it stops at (RULES.md D1166).
fn real(n: usize) -> f64 {
    count(u64::try_from(n).unwrap_or(u64::MAX))
}

/// \[DESIGN\] Whether the exchange of `plan`, a grouping or DISTINCT whose
/// part reads `rows` rows in morsels of `morsel` on `degree` threads, costs
/// as much as its threads gain. It is weighed by the groups the optimizer
/// estimates it makes (RULES.md D372), its columns counted by `db`'s
/// statistics as the statement sees them, `seen` (RULES.md D1089). It never
/// outweighs of columns not counted, nor of one group.
pub(super) fn outweighs(db: &State, seen: &Seen, plan: &Plan, rows: usize, (morsel, degree): (usize, usize)) -> bool {
    let Some(groups) = groups_of((db, seen), plan) else { return false };
    let (r, m, d) = (real(rows), real(morsel.min(rows).max(1)), real(degree.max(1)));
    let groups = groups.clamp(1.0_f64, r.max(1.0_f64));
    let pieces = cardenas(groups, m) * (r / m).ceil();
    let parallel = (r + pieces * PIECE_WORKED) / d + pieces * PIECE_MOVED + groups * GROUP_ORDERED;
    parallel >= r
}

/// The groups `plan` makes, a grouping by columns or DISTINCT of a
/// projection, as the optimizer estimates them, if the statistics count
/// each of its columns. It is none of a grouping by no column, one group.
fn groups_of(db: (&State, &Seen), plan: &Plan) -> Option<f64> {
    // A HAVING condition over a grouping is a part with it (RULES.md D1073).
    let plan = if let Plan::Filter { input, .. } = plan { input } else { plan };
    if let Plan::Aggregate { groups, est, input, .. } = plan {
        return (!groups.is_empty() && groups.iter().all(|&c| counted(db, input, c))).then_some(*est);
    }
    let Plan::Distinct { input, est, .. } = plan else { return None };
    let Plan::Project { exprs, .. } = &**input else { return None };
    (0..exprs.len()).all(|c| counted(db, input, c)).then_some(*est)
}

/// Whether the statistics of its table count the distinct values of column
/// `c` of the stream `plan`. A filter's column is counted as its input's,
/// and a projection's of a column as that column's.
fn counted(db: (&State, &Seen), plan: &Plan, c: usize) -> bool {
    if let Plan::SeqScan { table, .. } = plan {
        return db.1.statistics(db.0, table).and_then(|s| s.distinct(c)).is_some();
    }
    if let Plan::Filter { input, .. } = plan {
        return counted(db, input, c);
    }
    let Plan::Project { exprs, input, .. } = plan else { return false };
    let Some(Expr::Column(at)) = exprs.get(c) else { return false };
    counted(db, input, *at)
}

// Unit tests of the counts the exchange weighs (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::real;

    /// Verifies: [DESIGN] RULES.md D1166. A count past 2^32 stays itself,
    /// not `u32::MAX`, and a small one is exact.
    #[test]
    fn a_count_past_two_to_the_thirty_two_stays_itself() {
        assert!((real(1_000) - 1_000.0_f64).abs() < f64::EPSILON);
        let Ok(past) = usize::try_from(5_000_000_000_u64) else { return };
        assert!((real(past) - 5_000_000_000.0_f64).abs() < 0.5_f64, "{}", real(past));
    }
}
