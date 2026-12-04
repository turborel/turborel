//! \[EXTENSION\] A prepared INSERT of one row of dynamic parameters
//! executed once for many rows, each the values of its parameters
//! (RULES.md D530). A bulk copy does this with each batch of its rows.

use std::sync::Arc;

use super::super::area::commands;
use super::super::{Completion, Session};
use super::{Kind, Prepared};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::params::{Load, Params, conformed_row};
use crate::storage::Row;
use crate::storage::lanes::Lanes;
use crate::value::{DataType, Value};

/// The types of `p`'s parameters, as its rows' values are conformed to.
fn input_types(p: &Prepared) -> Vec<DataType> {
    p.inputs.iter().map(|t| t.clone().data_type()).collect()
}

/// SQLSTATE 07001, of an execution for many rows given none that does not
/// end a load.
fn no_rows() -> SqlError {
    let msg = "[DESIGN] an execution for many rows is given at least one, unless it ends a load";
    SqlError::new(Code::Dynamic, msg).with_state(SqlState::USING_CLAUSE_MISMATCH)
}

impl Session {
    /// \[EXTENSION\] How many rows a load under way in its transaction
    /// writes as one group (RULES.md D533), none if it writes none so. A
    /// copy then gives an execution that many rows, so each is a whole
    /// group.
    pub fn load_rows(&self) -> Option<usize> {
        self.inner.borrow().tx.as_ref().and_then(|tx| tx.load_rows().ok().flatten())
    }

    /// \[EXTENSION\] Executes `p`, an INSERT of one row of dynamic
    /// parameters, once for all of `rows`, each the values of its
    /// parameters. It does what as many executions of it would, one a row,
    /// as one statement, which fails whole if any row does. It is part
    /// `load` of a load (RULES.md D532). An execution that ends one may be
    /// given no rows, to end it alone.
    ///
    /// # Errors
    ///
    /// SQLSTATE 07001 if a row is not one value for each parameter [ISO/IEC
    /// 9075:1992 §17.9 GR5a], or if no row is given an execution that does
    /// not end a load. SQLCODE -910 if `p` is not such an INSERT. As
    /// `execute_prepared`.
    pub fn execute_prepared_rows(&self, p: &Prepared, rows: &[Row], load: Load) -> Result<Completion> {
        self.logged(p.sql(), || self.rows_unlogged(p, rows, load))
    }

    /// `execute_prepared_rows`'s work, whose entry in its user's log it
    /// keeps.
    fn rows_unlogged(&self, p: &Prepared, rows: &[Row], load: Load) -> Result<Completion> {
        if p.kind != Kind::Statement {
            return Err(super::super::write::not_given());
        }
        let types = input_types(p);
        let mut given = Vec::with_capacity(rows.len());
        for row in rows {
            Self::one_each(p, row.len())?;
            // [ISO/IEC 9075-2:2023 §4.37.5] A large object sent by its
            // locator is the value it names.
            given.push(conformed_row(self.unlocated(row)?, &types)?);
        }
        if given.is_empty() && load != Load::Ending {
            return Err(no_rows());
        }
        let first = given.first().cloned().unwrap_or_else(|| vec![Value::Null; types.len()]);
        let mut params = Params::executing(p.outputs.expanded(first)).implying(p.implicit.clone()).giving(given, load);
        self.inner.borrow_mut().dynamic.positioned = None;
        self.as_prepared(p, || self.execute_as(&p.sql, &mut params, Some((commands::EXECUTE, &p.plans)), None))
    }

    /// \[EXTENSION\] Executes `p` as `execute_prepared_rows` does, for the
    /// rows `lanes` holds by column, each cell the text of its parameter's
    /// value (RULES.md D1148). The cells are parsed straight into each
    /// column's type and written as a group where the load goes straight to
    /// groups and its table's rows need nothing a row alone gives. Else they
    /// are written as those rows, each cell cast as a value given is.
    ///
    /// # Errors
    ///
    /// As `execute_prepared_rows`. SQLSTATE 07001 if `lanes` has not a
    /// column for each parameter.
    pub fn execute_prepared_lanes(&self, p: &Prepared, lanes: Arc<Lanes>, load: Load) -> Result<Completion> {
        self.logged(p.sql(), || self.lanes_unlogged(p, lanes, load))
    }

    /// `execute_prepared_lanes`'s work, whose entry in its user's log it
    /// keeps.
    fn lanes_unlogged(&self, p: &Prepared, lanes: Arc<Lanes>, load: Load) -> Result<Completion> {
        if p.kind != Kind::Statement {
            return Err(super::super::write::not_given());
        }
        if lanes.rows == 0 && load != Load::Ending {
            return Err(no_rows());
        }
        if lanes.rows > 0 {
            Self::one_each(p, lanes.columns.len())?;
        }
        let types = input_types(p);
        let first = vec![Value::Null; types.len()];
        let mut params = Params::executing(p.outputs.expanded(first)).implying(p.implicit.clone()).giving_lanes(lanes, types, load);
        self.inner.borrow_mut().dynamic.positioned = None;
        self.as_prepared(p, || self.execute_as(&p.sql, &mut params, Some((commands::EXECUTE, &p.plans)), None))
    }
}
