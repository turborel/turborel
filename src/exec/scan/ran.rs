//! \[DESIGN\] (RULES.md D4111) The run-time constants of an index scan's
//! probe (`physical/run.rs`), each evaluated once as the scan opens and its
//! value placed where the planner put a null. A subquery among them runs
//! once, as a filter's runs once (`exec/subquery.rs`), and one of two rows
//! raises its cardinality error here [ISO/IEC 9075:1992 §7.11 GR1]. A null
//! value makes its comparison unknown for every row [X3.135-1986 §5.11
//! GR1], so no row is read and none is kept [§5.18 GR2].

use crate::error::Result;
use crate::exec::{Db, Runner, eval};
use crate::index::Probe;
use crate::physical::{RunBound, put};
use crate::storage::Row;
use crate::txn::TxId;

/// `probe`, each of `runs` evaluated in `db` by `tx` and placed, or none
/// if one is null, as its scan then reads no row. The rest are not
/// evaluated past a null, as their values are inessential (RULES.md D15).
///
/// # Errors
///
/// What evaluating one raises, and SQLCODE -910 if the probe has no place
/// for one.
pub(in crate::exec) fn ran(mut probe: Probe, runs: &[RunBound], db: &Db, tx: TxId) -> Result<Option<Probe>> {
    if runs.is_empty() {
        return Ok(Some(probe));
    }
    let (runner, none) = (Runner::new(db, tx), Row::new());
    for run in runs {
        let value = eval(&run.expr, &none, &runner)?;
        if value.is_null() {
            return Ok(None);
        }
        put(&mut probe, run.place, value)?;
    }
    Ok(Some(probe))
}
