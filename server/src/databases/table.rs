//! \[EXTENSION\] INFORMATION_SCHEMA.DATABASES, the databases a server serves
//! beside its default, as its default shows them to its owner (RULES.md
//! D1551). Each has a row, by its name, with the directory SERVER.DATABASES
//! gives it, whether it is open, closed, failed, or being opened or closed,
//! its connections while it is open, and why it failed. A database a
//! program gave has no directory. Of an open database kept on a store it
//! shows whether it holds its claim of the store's space, HOLDING or
//! FENCED, so the default's owner sees a database fenced that refuses
//! every statement of its own, SERVER's read among them (RULES.md D3541).
//! Any user but the owner sees no row.

use std::sync::Weak;

use turborel::catalog::ColumnDesc;
use turborel::error::Result;
use turborel::storage::Row;
use turborel::system::{Seen, SystemTable};
use turborel::value::Value;

use super::{CLOSED, Databases, FAILED, OPEN, Registry, State};
use crate::shown::{count, counted, text};

/// [ISO/IEC 9075:1992 §5.2 SR8] The length of NAME, an identifier's
/// longest.
const NAME_LENGTH: u32 = 128;
/// \[DESIGN\] The length of DIRECTORY and MESSAGE, room for a path or a
/// failure's message.
const TEXT_LENGTH: u32 = 1024;
/// The length of STATE, its longest word's, OPENING or CLOSING.
const STATE_LENGTH: u32 = 7;
/// The length of STORE_STATE, its longest word's, HOLDING.
const STORE_STATE_LENGTH: u32 = 7;

/// \[EXTENSION\] INFORMATION_SCHEMA.DATABASES.
pub(super) struct Table(pub(super) Weak<Registry>);

impl SystemTable for Table {
    fn name(&self) -> &'static str {
        "DATABASES"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text("NAME", NAME_LENGTH, true),
            text("DIRECTORY", TEXT_LENGTH, false),
            text("STATE", STATE_LENGTH, true),
            counted("CONNECTIONS"),
            text("MESSAGE", TEXT_LENGTH, false),
            text("STORE_STATE", STORE_STATE_LENGTH, false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let Some(registry) = self.0.upgrade() else { return Ok(Vec::new()) };
        if !seen.is_owner() {
            return Ok(Vec::new());
        }
        let databases = Databases(registry);
        let entries = databases.entries();
        let word = |s: &str| Value::Char(s.into());
        Ok(entries
            .iter()
            .map(|(name, entry)| {
                let (state, connections, message, store) = match &entry.state {
                    State::Open(served) => (OPEN, served.shown.connections(), None, served.db.store_state()),
                    State::Closed => (CLOSED, 0, None, None),
                    State::Failed(why) => (FAILED, 0, Some(why.as_str()), None),
                    State::Busy(doing) => (*doing, 0, None, None),
                };
                vec![
                    word(name),
                    entry.directory.as_deref().map_or(Value::Null, word),
                    word(state),
                    count(u64::try_from(connections).unwrap_or(u64::MAX)),
                    message.map_or(Value::Null, |m| word(&truncated(m))),
                    store.map_or(Value::Null, |s| word(s.word())),
                ]
            })
            .collect())
    }
}

/// `message`, cut to the length of MESSAGE, at a character's boundary.
fn truncated(message: &str) -> String {
    message.chars().take(usize::try_from(TEXT_LENGTH).unwrap_or(usize::MAX)).collect()
}

#[cfg(test)]
mod tests {
    use turborel::db::StoreState;

    use super::super::{CLOSING, OPENING};
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1551. A failure's message shown is
    /// cut to the column's length in characters, not bytes; a short one is
    /// kept whole; the words of the states fit their column.
    #[test]
    fn a_message_is_cut_to_its_column() {
        let long = "é".repeat(2000);
        assert_eq!(truncated(&long).chars().count(), 1024);
        assert_eq!(truncated("short"), "short");
        for word in [OPEN, CLOSED, FAILED, OPENING, CLOSING] {
            assert!(word.len() <= usize::try_from(STATE_LENGTH).unwrap(), "{word}");
        }
        for state in [StoreState::Holding, StoreState::Fenced] {
            assert!(state.word().len() <= usize::try_from(STORE_STATE_LENGTH).unwrap(), "{}", state.word());
        }
    }
}
