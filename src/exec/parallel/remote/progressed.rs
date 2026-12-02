//! \[EXTENSION\] How far each member has read of a part spread to it
//! (RULES.md D2645). A member tells, with each morsel's done message,
//! after the counts of its counted steps, the rows its scans have read in
//! the part so far, from its session's count of rows read. The node here
//! takes the latest each member told as that member's progress of the
//! pipeline's source, its scan, beside the scan's own count of the
//! morsels read here. A member of an older build tells no such count, and
//! a node of one reads none it is not told, as both read the counts they
//! know by place.

use std::sync::Arc;

use super::Remote;
use crate::physical::{Plan, Watch};
use crate::txn::SessionCounts;

/// The watch of the scan the stream `plan` reads, its pipeline's source,
/// none if it reads none.
pub(super) fn source(plan: &Plan) -> Watch {
    let mut node = plan;
    loop {
        node = match node {
            Plan::SeqScan { watch, .. } => return watch.clone(),
            Plan::Filter { input, .. } | Plan::Project { input, .. } | Plan::Aggregate { input, .. } | Plan::Distinct { input, .. } => {
                input
            }
            Plan::HashJoin { left, .. } | Plan::OuterJoin { left, .. } | Plan::IndexJoin { left, .. } => left,
            Plan::Window { window, .. } => &window.input,
            Plan::Counted(c) => &c.input,
            Plan::SemiJoin(s) => &s.left,
            Plan::Nearest(_)
            | Plan::IndexScan { .. }
            | Plan::Product { .. }
            | Plan::Sort { .. }
            | Plan::MergeJoin(_)
            | Plan::RangeJoin(_)
            | Plan::MarkJoin(_)
            | Plan::SetOp { .. }
            | Plan::Append { .. }
            | Plan::System { .. }
            | Plan::Values { .. }
            | Plan::MergeAppend { .. }
            | Plan::Limit { .. }
            | Plan::Recursive { .. }
            | Plan::WorkTable { .. }
            | Plan::Transition { .. }
            | Plan::Unnest(_)
            | Plan::Recognize { .. }
            | Plan::Polymorphic(_)
            | Plan::Parallel(_)
            | Plan::Transfer(_)
            | Plan::Shared(_) => return Watch::default(),
        };
    }
}

impl Remote {
    /// Notes what `member` told of its rows read with a morsel's `counts`,
    /// the place after its `steps` counted steps', if it told any.
    pub(super) fn told(&self, member: u32, counts: &[u64], steps: usize) {
        if let Some((watching, &rows)) = self.watch.counted().zip(counts.get(steps)) {
            watching.member_counted(u64::from(member), rows);
        }
    }
}

/// What a member's part has read so far, of the session's count `read`
/// from `base`, as it rose since the part began.
pub(super) fn read_since(read: &(Arc<SessionCounts>, u64)) -> u64 {
    let (counts, base) = read;
    counts.rows_read().saturating_sub(*base)
}
