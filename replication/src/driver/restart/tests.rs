//! Unit tests of which failures start a driver again in place (RULES.md
//! D1429, D3640).

use turborel::error::{Code, SqlError, SqlState};

use super::restarts;

/// Verifies: [DESIGN] RULES.md D1429, D3640, MC/DC of `restarts`. A
/// driver failed of I/O is started again (SQLCODE -915), and so is one
/// failed of a limit on resources (SQLCODE -918), as STORAGE.MAX_BYTES
/// refusing a spill file fails it with SQLSTATE 53100. Each decides alone
/// against a defect (SQLCODE -910), which stays a halt. Regression test
/// (R-TEST-7). A driver failed of the limit stayed halted, so a member
/// that met it as it applied or opened again never moved on.
#[test]
fn a_driver_failed_of_io_or_of_a_resource_limit_starts_again() {
    assert!(restarts(&SqlError::new(Code::Io, "[TOOL] the disk is full")), "of I/O");
    let refused = SqlError::new(Code::Resources, "[TOOL] past the limit").with_state(SqlState::DISK_FULL);
    assert!(restarts(&refused), "of the limit");
    assert!(!restarts(&SqlError::new(Code::Api, "[TOOL] a defect")), "a defect");
}
