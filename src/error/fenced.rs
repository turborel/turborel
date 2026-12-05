//! \[EXTENSION\] The SQLSTATE of a statement of a database kept in a store
//! whose claim of its space another opener took (RULES.md D3541). A class
//! beginning with a letter from I to Z is the implementation's, and so is
//! each of its subclasses but 000 [ISO/IEC 9075-2:2023 §24.1]. So it is of
//! Turborel's class TB, beside a removed member's TBR04 (RULES.md D3331).

use super::SqlState;

impl SqlState {
    /// \[EXTENSION\] A statement of a database whose claim of its store's
    /// space another opener took, which serves nothing (SQLCODE -917,
    /// RULES.md D3541).
    pub const FENCED: SqlState = SqlState::of_bytes(*b"TBS01");
}
