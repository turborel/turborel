//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.FILE_FORMATS
//! shows each kind of file of a database kept in a directory. It tells how
//! much of it is still in other formats than STORAGE.ENCODINGS and
//! STORAGE.CHECKSUM_KEY name (RULES.md D48, `db/rekey.rs`). It is an object
//! "associated with INFORMATION_SCHEMA" this implementation adds. As with
//! MEMORY_RESERVATIONS, the database's owner sees the rows and no other
//! user does.

use super::{Seen, SystemTable, count, counted, text, text_column, yes};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;

/// \[EXTENSION\] INFORMATION_SCHEMA.FILE_FORMATS.
pub(super) struct FileFormats;

impl SystemTable for FileFormats {
    fn name(&self) -> &'static str {
        "FILE_FORMATS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![text_column(("KIND", 7), true), text_column(("IS_SETTLED", 3), true), counted("BEHIND", true)]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.is_owner() {
            return Ok(Vec::new());
        }
        Ok(seen.state.formats_behind()?.into_iter().map(|f| vec![text(f.kind), yes(f.settled), count(f.behind)]).collect())
    }
}
