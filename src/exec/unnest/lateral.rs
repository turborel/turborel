//! \[DESIGN\] (RULES.md D1605) A lateral derived table's rows of an input
//! row, made by its query planned once with slots, as a part's thread or
//! a member of its replica group makes them.
//!
//! The slots take the values of the row's outer references, and the
//! query's plan runs with them in the statement's snapshot, its work held
//! in the database's work areas and its reads stopped as the statement
//! is (RULES.md D38, D44). Its rows are gathered as the query's subquery
//! gathers them, by its own set function, so a multiset that overflows
//! raises what the subquery raises. Then they make the rows the
//! collection derived table makes of its collection (`exec/unnest.rs`).
//!
//! A slot placed in a probe or a nearest read's measure holds a null as
//! no comparison holds it, so of such a query a row with a null among its
//! outer values runs the subquery as the serial plan runs it, planned with
//! its values. Of any other query a null slot is the null it stands for. A member has no subquery, and
//! declines the row's morsel, which is then read here (RULES.md D1519).
//! So does a member whose run gathers more rows than a multiset holds.

use std::sync::Arc;

use super::{collection, made_of, of_row};
use crate::error::{Code, Result, SqlError};
use crate::exec::{Db, Runner, eval, execute};
use crate::logical::{Lateral, Unnest};
use crate::storage::Row;
use crate::value::Value;

/// Why a member declines a morsel it cannot make the rows of alone.
const DECLINED: &str = "[DESIGN] a member cannot run a lateral derived table's query for this row alone";

/// The rows `u`, whose query `lateral` is planned with slots, makes of
/// the input row `row`, its expressions evaluated by `runner`.
///
/// # Errors
///
/// What the query raises, run for the row, and SQLCODE -910 of a member's
/// row it cannot run alone (`DECLINED`).
pub(in crate::exec) fn lateral_rows(u: &Unnest<()>, lateral: &Lateral, row: Row, runner: &Runner) -> Result<Vec<Row>> {
    let values = lateral.slots.iter().map(|e| eval(e, &row, runner)).collect::<Result<Vec<Value>>>()?;
    if lateral.keyed && values.iter().any(Value::is_null) {
        // A member's plan has no collections to run as the serial plan does.
        return if u.collections.is_empty() { Err(declined()) } else { of_row(u, row, runner) };
    }
    let (db, tx) = runner.running();
    let slotted = Db::slotted(db, Arc::from(values));
    let rows = execute(lateral.inner.clone(), &slotted, tx);
    let gathered = match &lateral.gathered {
        Some(agg) => {
            let mut acc = agg.func.0.accumulator(agg.result.clone());
            for read in rows {
                let made = read?;
                acc.update(&agg.arg.as_ref().map_or(Ok(Value::Null), |arg| eval(arg, &made, runner))?)?;
            }
            acc.finish()?
        }
        None => elements(rows, lateral.width)?,
    };
    made_of(u, row, &[collection(gathered)?], runner)
}

/// The multiset of the ROWs of the first `width` columns of `rows`, as a
/// member gathers them. It declines past the most a multiset holds, whose
/// overflow is raised here.
fn elements(rows: crate::exec::RowIter, width: usize) -> Result<Value> {
    let most = crate::value::types::multiset::most();
    let mut elements = Vec::new();
    for read in rows {
        let made = read?;
        if elements.len() >= most {
            return Err(declined());
        }
        elements.push(Value::Row(made.get(..width).unwrap_or(&made).into()));
    }
    Ok(Value::Multiset(elements.into()))
}

/// The error of a member's morsel it declines.
fn declined() -> SqlError {
    SqlError::new(Code::Api, DECLINED)
}
