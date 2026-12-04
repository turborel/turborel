//! \[EXTENSION\] The SQLSTATE of a user statement a holder of USER_ADMIN is
//! refused for its target (RULES.md D2748), of a statement of the owner's
//! a holder of OPERATOR is refused (RULES.md D3004), and of a certificate
//! refused at sign-in as issued before its user's cutoff (RULES.md D3023),
//! and of each statement refused of a user the node's USERS.PINNED names
//! (RULES.md D3383). A class beginning with a digit from 0 to 4 is the standard's, and a
//! subclass beginning with T is the implementation's [ISO/IEC 9075-2:2023
//! §24.1]. So the refusals of a statement are of class 42, of access rule
//! violation, as every refusal of a privilege is, and that of a
//! certificate of class 28, of invalid authorization specification, as
//! every refusal of a sign-in is.

use super::SqlState;

impl SqlState {
    /// \[EXTENSION\] A holder of USER_ADMIN named a user it does not manage,
    /// the owner, a holder or itself, or a new user's name the database
    /// knows already (SQLCODE -104, RULES.md D2743, D2744, D2746, D3001).
    /// A holder of OPERATOR ran a statement of the owner's the role does
    /// not permit (RULES.md D3004).
    pub const USER_NOT_MANAGED: SqlState = SqlState::of_bytes(*b"42T01");

    /// \[EXTENSION\] A client's certificate, verified and naming its user,
    /// was issued before the cutoff its user keeps, so it signs the user in
    /// no more (SQLCODE -919, RULES.md D3023).
    pub const CERTIFICATE_BEFORE_CUTOFF: SqlState = SqlState::of_bytes(*b"28T01");

    /// \[EXTENSION\] ALTER USER named a user the node's USERS.PINNED pins,
    /// to change its password, its sign-in or its certificate cutoff
    /// (SQLCODE -104, RULES.md D3382, D3383).
    pub const PINNED_SIGN_IN: SqlState = SqlState::of_bytes(*b"42T03");

    /// \[EXTENSION\] ALTER USER ... NOT PROTECTED named a user the node's
    /// USERS.PINNED pins (SQLCODE -104, RULES.md D3382, D3383).
    pub const PINNED_PROTECTION: SqlState = SqlState::of_bytes(*b"42T04");

    /// \[EXTENSION\] DROP USER named a user the node's USERS.PINNED pins
    /// (SQLCODE -104, RULES.md D3382, D3383).
    pub const PINNED_USER_DROPPED: SqlState = SqlState::of_bytes(*b"42T05");
}
