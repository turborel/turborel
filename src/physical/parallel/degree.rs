//! \[DESIGN\] (RULES.md D291, D1241, D1580) The degree a part runs at, of
//! the rows it reads, unless a serial scan by batch serves it better or it
//! is a nearest read in rounds its threads gain nothing on (`rounds.rs`).

use super::{Asked, Plan, by_batch, rounds};

impl Asked<'_> {
    /// The degree of the part `plan` reading `rows` rows. It is 1 to run it
    /// alone, as of one a serial scan by batch serves better, and of a read
    /// in rounds no more than its threads gain on (RULES.md D1580).
    /// \[DESIGN\] (RULES.md D1241) A sort asked for its first rows alone is
    /// a part whatever it reads. Its morsels are read and sorted by batch,
    /// share the bound of its first key and make only the rows they keep.
    pub(super) fn degree(self, plan: &Plan, rows: usize) -> usize {
        if self.batch_serves(plan) {
            return 1;
        }
        let degree = self.by_rows(rows);
        if let Plan::Nearest(read) = plan { rounds::degree(self.db, read, degree) } else { degree }
    }

    /// Whether a serial scan by batch serves the part `plan` better than
    /// its threads would, as `degree` says.
    pub(super) fn batch_serves(self, plan: &Plan) -> bool {
        let topped = self.first && matches!(plan, Plan::Sort { .. });
        crate::exec::batched(self.db) && !topped && by_batch(self.db, plan)
    }
}
