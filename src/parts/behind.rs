//! \[DESIGN\] A test's hold of the members of a group behind (RULES.md
//! D1512). While it holds a table, a member asked a part that reads that
//! table takes itself never to reach the part's position. It waits out
//! its bound as a member truly behind does and declines, and the asker
//! reads the part itself. Only the test hooks build it.

use std::sync::Mutex;

use crate::db::State;
use crate::parts::wire::Open;
use crate::spread::fragment;
use crate::sync::lock_builtin;

/// The table a test holds the members behind on, named as it prints.
static HELD: Mutex<Option<String>> = Mutex::new(None);

/// Holds every member asked a part reading `table`, a qualified name as
/// it prints, behind its position, or none again.
pub fn hold_behind(table: Option<&str>) {
    *lock_builtin(&HELD) = table.map(str::to_owned);
}

/// Whether `open`, a part asked of `st`, reads the table held behind.
pub(super) fn holds(st: &State, open: &Open) -> bool {
    let Some(held) = lock_builtin(&HELD).clone() else { return false };
    fragment::decode(&open.fragment, st).is_ok_and(|part| part.tables.iter().any(|t| t.name.to_string() == held))
}
