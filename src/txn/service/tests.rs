//! Unit tests of the end of a service of the database (RULES.md D3824).

use super::super::Transactions;
use crate::error::{Code, SqlError};

/// Verifies: [DESIGN] RULES.md D3824. A service's end is not reached while
/// its changes go on, and is reached as they stop, so the files that watch
/// it make none of the database's own from then on.
#[test]
fn a_service_ends_as_its_changes_stop() {
    let tx = Transactions::default();
    let end = tx.files_end();
    assert!(!end.ended(), "its changes go on");
    tx.stop_changes(&SqlError::new(Code::Io, "[TOOL] injected: a sync of the log failed"));
    assert!(end.ended(), "its changes stopped");
    assert!(tx.files_end().ended(), "the same end, asked again");
}
