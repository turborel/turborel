//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1]
//! INFORMATION_SCHEMA.ASSERTION_TOTALS shows the committed totals each
//! assertion keeps (RULES.md D51, `db/assertions/kept.rs`). It is an object
//! "associated with INFORMATION_SCHEMA" this implementation adds. A row is
//! one form that keeps totals. It gives the form's place among the
//! assertion's forms, its kind (SUM, AVG, COUNT or nulls alone), the values
//! counted, the nulls, the sum, and the rows of them kept, which a fold
//! makes one. As ASSERTIONS shows an assertion [§21.2.17], its schema's
//! owner sees them.

use super::{Seen, SystemTable, counted, identifier, text_column};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;

/// \[DESIGN\] The longest sum shown. It is the 39 digits of 128 bits, a
/// sign and a point.
pub(crate) const TOTAL_LENGTH: u32 = 41;

/// \[EXTENSION\] INFORMATION_SCHEMA.ASSERTION_TOTALS.
pub(super) struct AssertionTotals;

impl SystemTable for AssertionTotals {
    fn name(&self) -> &'static str {
        "ASSERTION_TOTALS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            identifier("CONSTRAINT_CATALOG", true),
            identifier("CONSTRAINT_SCHEMA", true),
            identifier("CONSTRAINT_NAME", true),
            counted("FORM_NUMBER", true),
            text_column(("KIND", 5), true),
            counted("VALUE_COUNT", false),
            counted("NULL_COUNT", true),
            text_column(("TOTAL", TOTAL_LENGTH), false),
            counted("ROWS_KEPT", true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        seen.state.assertion_totals(seen.auth)
    }
}
