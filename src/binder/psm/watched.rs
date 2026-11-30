//! \[EXTENSION\] A breakpoint's condition, bound where the target stopped
//! (RULES.md D1477). It is bound as a condition of the program is
//! (`ProgramBinder::condition`), a leaf of one row of its truth value
//! whose references to parameters, transition variables and SQL variables
//! are slots of the frame, so it reads the frame's values as they are.

use std::collections::BTreeSet;

use super::super::{Binder, Context, Scope};
use super::ONE_ROW;
use crate::ast::{self, QueryExpression, RowElement, SearchCondition, ValueExpression, ValuesRow};
use crate::error::{At, Result};
use crate::logical::Leaf;

/// Where a breakpoint's condition begins in its own text.
const BEGINS: usize = 0;

/// `condition` bound in `cx`, whose parameters give the frame's scope, as
/// a leaf of its truth value. It may invoke no function that possibly
/// modifies SQL-data, as the target is within a statement.
///
/// # Errors
///
/// The binding's, as of a name in no scope, at its place in the condition.
pub(crate) fn bind_watched(cx: Context<'_>, condition: &SearchCondition) -> Result<Leaf> {
    let binder = Binder::new(cx, None, (Vec::new(), Vec::new(), Vec::new()), BTreeSet::new());
    let value = ValueExpression::Boolean(Box::new(condition.clone()));
    let query = QueryExpression::Values(vec![ValuesRow { elements: vec![RowElement::Value(value, BEGINS)], at: BEGINS }]);
    let s = ast::Subquery { query, at: BEGINS };
    let (bound, _) = binder.subquery_hosting(&s, Scope::Rows(ONE_ROW), false).or_at(BEGINS)?;
    Ok(Leaf { query: bound, at: BEGINS })
}
