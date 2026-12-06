//! \[DESIGN\] (RULES.md D1570) For a test, each index scan of a query's
//! plan, whether its method cuts its probe as the plan and EXPLAIN take it
//! (`index::scan_cut_order`), and whether its index cuts it when asked
//! (`Index::cuts`), as a part's read asks. A test so shows that a cut is
//! named only of a read its index cuts.

use super::super::{Session, State};
use crate::error::Result;
use crate::params::Params;
use crate::physical::Plan;

/// \[DESIGN\] How deep a plan is walked (RULES.md R-CF-6). It is deeper
/// than any plan the binder makes nests. A scan below it is not given.
const MAX_DEPTH: usize = 1_024;

/// \[DESIGN\] (RULES.md D3937) The parts its index is asked to cut a scan
/// into. A test asks only whether an index gives cuts, which no count
/// above one changes, so it is no tuning value. Eight is a part with a
/// few morsels for each of a few threads.
const PARTS: usize = 8;

/// \[DESIGN\] An index scan of a planned query, as `Session::scan_cuts`
/// gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanCut {
    /// The index read.
    pub index: String,
    /// Whether its method cuts its probe, as the plan takes it.
    pub planned: bool,
    /// Whether its index gives cuts of its probe when asked.
    pub cut: bool,
}

impl Session {
    /// \[DESIGN\] (RULES.md D1570) Each index scan of the plan of `sql`, a
    /// `<cursor specification>`, in the order EXPLAIN writes them.
    ///
    /// # Errors
    ///
    /// As planning `sql` fails, or an index it reads is not found.
    pub fn scan_cuts(&self, sql: &str) -> Result<Vec<ScanCut>> {
        let call = self.enter()?;
        let _running = self.admit(&call)?;
        let st = call.state();
        let spec = Self::parse_cursor(st, sql, &Params::new())?;
        let mut plan = self.compile(st, &spec, &Params::new())?.physical;
        let mut out = Vec::new();
        scans(st, &mut plan, 0, &mut out)?;
        Ok(out)
    }
}

/// Adds to `out` each index scan of `plan`, `depth` below the top.
fn scans(st: &State, plan: &mut Plan, depth: usize, out: &mut Vec<ScanCut>) -> Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    if let Plan::IndexScan { index, method, probe, .. } = plan {
        let cut = st.index_of(index)?.cuts(probe, PARTS).is_some();
        let planned = crate::index::scan_cut_order(method, probe).is_some();
        out.push(ScanCut { index: index.clone(), planned, cut });
    }
    let below = depth.saturating_add(1);
    let mut found = Ok(());
    plan.each_input(&mut |input| {
        if found.is_ok() {
            found = scans(st, input, below, out);
        }
    });
    found
}
