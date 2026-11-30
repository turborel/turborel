//! A statement run directly or prepared, admitted under its user's
//! STATEMENT LIMIT (RULES.md D1486), and its errors placed at its table.

use super::super::prepared::Keeping;
use super::super::{Call, Completion, Session};
use super::target_of;
use crate::ast::SqlStatement;
use crate::binder::qualify;
use crate::error::Result;
use crate::params::Params;

impl Session {
    /// `stmt`, parsed, run in the call `call`, counted under its user's
    /// STATEMENT LIMIT while it runs (RULES.md D1486). An error is placed
    /// at the table it writes, if any.
    pub(super) fn execute_admitted(
        &self,
        call: &Call<'_>,
        stmt: &SqlStatement,
        params: &mut Params,
        keeping: Option<&Keeping<'_>>,
    ) -> Result<Completion> {
        let _running = self.admit_counted(call, stmt)?;
        let target = target_of(stmt).map(|t| qualify(t, &self.default_schema()));
        self.execute_parsed(call, stmt, params, keeping).map_err(|e| match target {
            Some(t) => e.or_about_table(t.parts()),
            None => e,
        })
    }
}
