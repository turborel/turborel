//! \[EXTENSION\] The SQLSTATE of a request of a cluster's node refused
//! because a node's certificate binds it to other ranges (RULES.md D3590).
//! A class beginning with a digit from 0 to 4 is the standard's, and a
//! subclass beginning with T is the implementation's [ISO/IEC 9075-2:2023
//! §24.1]. So it is of class 28, of invalid authorization specification,
//! as every refusal of whom a certificate signs in is.

use super::SqlState;

impl SqlState {
    /// \[EXTENSION\] A node of a cluster asked of a range its certificate,
    /// or the certificate of the node it asked, does not bind (SQLCODE
    /// -104, RULES.md D3590, D3720).
    pub const RANGE_NOT_BOUND: SqlState = SqlState::of_bytes(*b"28T02");
}
