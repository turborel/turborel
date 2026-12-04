//! \[EXTENSION\] The SQLSTATE of a user statement a holder of USER_ADMIN is
//! refused for its target (RULES.md D2748), and of a statement of the
//! owner's a holder of OPERATOR is refused (RULES.md D3004). A class beginning with a digit
//! from 0 to 4 is the standard's, and a subclass beginning with T is the
//! implementation's [ISO/IEC 9075-2:2023 §24.1], so it is of class 42, of
//! access rule violation, as every refusal of a privilege is.

use super::SqlState;

impl SqlState {
    /// \[EXTENSION\] A holder of USER_ADMIN named a user it does not manage,
    /// the owner, a holder or itself, or a new user's name the database
    /// knows already (SQLCODE -104, RULES.md D2743, D2744, D2746, D3001).
    /// A holder of OPERATOR ran a statement of the owner's the role does
    /// not permit (RULES.md D3004).
    pub const USER_NOT_MANAGED: SqlState = SqlState::of_bytes(*b"42T01");
}
