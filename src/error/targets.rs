//! \[EXTENSION\] The SQLSTATE of a backup's target the node does not allow
//! (RULES.md D3052). A class beginning with a digit from 0 to 4 is the
//! standard's, and a subclass beginning with T is the implementation's
//! [ISO/IEC 9075-2:2023 §24.1], so it is of class 42, of access rule
//! violation, as every refusal of a privilege is.

use super::SqlState;

impl SqlState {
    /// \[EXTENSION\] A statement of backups named a target that the node's
    /// BACKUP.TARGETS does not list, nor ARCHIVE.TARGET, or SET DATABASE
    /// named such an ARCHIVE.TARGET (SQLCODE -104, RULES.md D3050, D3052).
    pub const TARGET_NOT_ALLOWED: SqlState = SqlState::of_bytes(*b"42T02");
}
