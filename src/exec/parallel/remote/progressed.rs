//! \[EXTENSION\] How far each member has read of a part spread to it
//! (RULES.md D2645). A member tells, with each morsel's done message,
//! after the counts of its counted steps, the rows the part's scan has
//! read on it so far, by a count its scan is given as the part begins
//! (`parts/asked.rs`). The node here
//! takes the latest each member told as that member's progress of the
//! pipeline's source, its scan, beside the scan's own count of the
//! morsels read here. The count is one more in the done message's list of
//! counts, so the message's form is as it was (`parts/wire.rs`). A node
//! of an older build reads the counts of its own counted steps by place
//! and leaves the one past them unread. A member of an older build tells
//! none, and its rows are shown as not known, never as none.
//!
//! \[EXTENSION\] Past the rows read a member tells, if its system tells a
//! thread's CPU time, the nanoseconds of CPU the morsel took on it, which
//! the asker adds to its database's CPU time (RULES.md D3579,
//! `threads/clocks.rs`). It is one more count again, which an older node
//! leaves unread, and a member that tells none adds none.

use super::Remote;
use crate::physical::{Plan, Watch};

/// The watch of the scan the stream `plan` reads, its pipeline's source,
/// none if it reads none. It is the plan's own, not a copy, so a count
/// given it is the one the scan's morsels add to.
pub(crate) fn source(plan: &Plan) -> Option<&Watch> {
    let mut node = plan;
    loop {
        node = match node {
            Plan::SeqScan { watch, .. } => return Some(watch),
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
            | Plan::Shared(_) => return None,
        };
    }
}

impl Remote {
    /// Notes what `member` told of its rows read with a morsel's `counts`,
    /// the place after its `steps` counted steps'.
    pub(super) fn told(&self, member: u32, counts: &[u64], steps: usize) {
        told(&self.watch, member, (counts, steps));
        clocked(&self.clocks, (counts, steps));
    }
}

/// Adds to `clocks` the CPU time a member told with a morsel's `counts`,
/// the count after its rows read, past its `steps` counted steps', if it
/// told one (RULES.md D3579).
fn clocked(clocks: &crate::threads::Clocks, (counts, steps): (&[u64], usize)) {
    if let Some(&nanos) = counts.get(steps.saturating_add(1)) {
        clocks.told(nanos);
    }
}

/// Notes on `watch`'s count what `member` told with a morsel's `counts`,
/// its rows read at the place after its `steps` counted steps', or that
/// it told none, as a member of an older build does not.
fn told(watch: &Watch, member: u32, (counts, steps): (&[u64], usize)) {
    if let Some(watching) = watch.counted() {
        watching.member_counted(u64::from(member), counts.get(steps).copied());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parts::wire::Message;
    use crate::physical::Count;

    /// The counts of `bytes`, a done message of morsel 3 with no tally and
    /// no error, none if it is not one.
    fn counts_of(bytes: &[u8]) -> Option<Vec<u64>> {
        if let Ok(Message::Done(3, counts, None, None)) = Message::decode(bytes) { Some(counts) } else { None }
    }

    /// A done message of morsel 3, its counts `counts`, with no tally and
    /// no error.
    fn done(counts: &[u64]) -> Vec<u8> {
        let mut bytes = vec![7, 3, 0, 0, 0];
        bytes.extend(u32::try_from(counts.len()).unwrap().to_le_bytes());
        for c in counts {
            bytes.extend(c.to_le_bytes());
        }
        bytes.extend([0, 0]);
        bytes
    }

    /// Verifies: [EXTENSION] RULES.md D2645, D1515. A newer member's done
    /// message, its one counted step's count then its rows read, is the
    /// bytes of the form a part's messages had, and reads back whole. A
    /// node reading the counts of its one step by place, as an older one
    /// does, takes its step's and no more, and a newer one notes the rows
    /// read. An older member's message, of its step's count alone, reads
    /// back, and the member's rows are noted as not known, not as none.
    #[test]
    fn a_members_rows_read_ride_its_done_counts_either_way() {
        let newer = Message::Done(3, vec![7, 900], None, None).encode();
        assert_eq!(newer, [7, 3, 0, 0, 0, 2, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 132, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(newer, done(&[7, 900]));
        let counts = counts_of(&newer).unwrap();
        let stepped: Vec<u64> = [0_u64].iter().zip(&counts).map(|(_, c)| *c).collect();
        assert_eq!(stepped, [7], "an older node takes its step's count");
        let (watch, rows) = (Watch::default(), Count::alone(1));
        watch.give(rows.clone());
        told(&watch, 2, (&counts, 1));
        assert_eq!(rows.members(), [(2, Some(900))]);
        let older = done(&[7]);
        let fewer = counts_of(&older).unwrap();
        told(&watch, 5, (&fewer, 1));
        assert_eq!(rows.members(), [(2, Some(900)), (5, None)], "not known");
    }

    /// Verifies: [EXTENSION] RULES.md D3579, D3570. A member's done message
    /// with its CPU time past its rows read reads back whole, an older
    /// node taking its step's count alone, and the asker adds the time to
    /// its database's. A message of no time, as an older member or one
    /// whose system tells none sends, adds none.
    #[test]
    fn a_members_cpu_time_rides_its_done_counts_into_the_askers_time() {
        let newer = Message::Done(3, vec![7, 900, 4_000], None, None).encode();
        assert_eq!(newer, done(&[7, 900, 4_000]));
        let counts = counts_of(&newer).unwrap();
        let stepped: Vec<u64> = [0_u64].iter().zip(&counts).map(|(_, c)| *c).collect();
        assert_eq!(stepped, [7], "an older node takes its step's count");
        let clocks = crate::threads::Clocks::default();
        let before = clocks.nanos();
        clocked(&clocks, (&counts, 1));
        clocked(&clocks, (&counts_of(&done(&[7, 900])).unwrap(), 1));
        clocked(&clocks, (&counts_of(&done(&[7])).unwrap(), 1));
        if before.is_some() {
            assert_eq!(clocks.nanos(), Some(4_000), "the told time alone");
        }
    }

    /// Verifies: [EXTENSION] RULES.md D2645. A count given to the source of
    /// a part a member reads, its scan's watch, is held by the plan's own
    /// scan, not by a copy, so the morsels read of that plan add to it, and
    /// a plan of no scan has no source.
    #[test]
    fn a_count_given_to_the_source_is_the_scans_own() {
        let table = crate::catalog::QualifiedName { auth: "A".into(), ident: "T".into() };
        let plan = Plan::SeqScan {
            watch: Watch::default(),
            table,
            columns: vec![0],
            rows: 0,
            cost: 0.0_f64,
            order: Vec::new(),
            backward: false,
            most: None,
            located: false,
        };
        let rows = Count::alone(1);
        source(&plan).unwrap().give(rows.clone());
        let Plan::SeqScan { watch, .. } = &plan else { panic!("a scan") };
        watch.counted().unwrap().add(5);
        assert_eq!(rows.rows(), 5, "the scan's own count");
        assert!(source(&Plan::Values { rows: Vec::new(), detail: String::new() }).is_none());
    }
}
