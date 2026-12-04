//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.STATEMENT_LOG
//! shows the entries of the log of statements (`db/users/statement_log.rs`,
//! RULES.md D2987). It is an object "associated with INFORMATION_SCHEMA"
//! this implementation adds. The database's owner sees every entry, a
//! holder of USER_ADMIN those of the users it manages (RULES.md D2747),
//! and any other user none, its own neither.
//!
//! A row is a part of an entry. USER_NAME is the user as it signed in,
//! ENTRY the position of the entry's record, which orders the entries and
//! tells them apart, and PART the part's number from 1. STATEMENT is the
//! statement's text, whole, but for one longer than the longest character
//! string, which is shown in parts of that length, in order. BEGAN and
//! ENDED are when it began and ended, RETURNED_SQLSTATE its completion's
//! or the condition's that refused or failed it, named as GET DIAGNOSTICS
//! names it, as SQLSTATE is a reserved word, and ROW_COUNT the rows it changed
//! or gave.

use super::sizes::maybe;
use super::statements::{time_column, unix_time};
use super::{Seen, SystemTable, cardinal, count, counted, identifier, number, text, text_column};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;
use crate::value::MAX_CHARACTER_LENGTH;

/// The characters of a SQLSTATE.
const SQLSTATE_LENGTH: u32 = 5;

/// \[EXTENSION\] INFORMATION_SCHEMA.STATEMENT_LOG.
pub(super) struct StatementLog;

impl SystemTable for StatementLog {
    fn name(&self) -> &'static str {
        "STATEMENT_LOG"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            identifier("USER_NAME", true),
            counted("ENTRY", true),
            cardinal("PART", true),
            text_column(("STATEMENT", MAX_CHARACTER_LENGTH), true),
            time_column("BEGAN"),
            time_column("ENDED"),
            text_column(("RETURNED_SQLSTATE", SQLSTATE_LENGTH), true),
            counted("ROW_COUNT", false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let st = seen.state;
        let mut rows = Vec::new();
        for (at, entry) in st.ran.statement_log.all(st.statement_retention()) {
            // [EXTENSION] RULES.md D2987. The owner's, and a holder's of the
            // users it manages, as USERS shows them.
            if !seen.manages(&entry.user) {
                continue;
            }
            for (n, part) in parts(&entry.text).into_iter().enumerate() {
                rows.push(vec![
                    text(&entry.user),
                    count(at),
                    number(n.saturating_add(1)),
                    text(&part),
                    unix_time(entry.began),
                    unix_time(entry.ended),
                    text(entry.state.as_str()),
                    maybe(Some(entry.rows)),
                ]);
            }
        }
        Ok(rows)
    }
}

/// `text` in parts of the longest character string, in order; one, empty,
/// of an empty text.
fn parts(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let longest = usize::try_from(MAX_CHARACTER_LENGTH).unwrap_or(usize::MAX);
    let mut parts: Vec<String> = chars.chunks(longest).map(|part| part.iter().collect()).collect();
    if parts.is_empty() {
        parts.push(String::new());
    }
    parts
}

// Unit tests of a text's parts (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2987. A text of the longest
    /// character string is one part; a character more makes two, the
    /// second that character, counted in characters, not octets; an empty
    /// text is one empty part.
    #[test]
    fn a_long_text_is_shown_in_parts() {
        let longest = usize::try_from(MAX_CHARACTER_LENGTH).unwrap();
        assert_eq!(parts(&"é".repeat(longest)).len(), 1);
        let two = parts(&format!("{}✓", "é".repeat(longest)));
        assert_eq!((two.len(), two[1].as_str()), (2, "✓"));
        assert_eq!(parts(""), [String::new()]);
    }
}
