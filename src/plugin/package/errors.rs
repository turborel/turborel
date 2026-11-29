//! \[EXTENSION\] The conditions a package is refused with (RULES.md
//! D172, D173). They are of class 38. Subclasses beginning with T are
//! this implementation's own [ISO/IEC 9075-2:2023 §24.1].

use crate::error::{Code, SqlError, SqlState};

/// \[DESIGN\] A file of a package, or the package, is not what its digest
/// says. It changed after it was packed or installed.
pub const CHANGED: SqlState = SqlState::of_bytes(*b"38T07");
/// \[DESIGN\] A package is unsigned, signed by no key trusted, or
/// its signature does not verify.
pub const UNTRUSTED: SqlState = SqlState::of_bytes(*b"38T08");
/// \[DESIGN\] No versions satisfy every requirement. The cause is a
/// conflict, a cycle, or a package of which no version is found.
pub const CONFLICT: SqlState = SqlState::of_bytes(*b"38T09");

/// The error 38T07, saying `why`.
pub fn changed(why: &str) -> SqlError {
    SqlError::new(Code::Data, format!("[EXTENSION] the package changed: {why}")).with_state(CHANGED)
}

/// The error 38T08, saying `why`.
pub fn untrusted(why: &str) -> SqlError {
    SqlError::new(Code::Privilege, format!("[EXTENSION] the package is not trusted: {why}")).with_state(UNTRUSTED)
}

/// The error 38T09, saying `why`.
pub fn conflict(why: &str) -> SqlError {
    SqlError::new(Code::Data, format!("[EXTENSION] the packages cannot be resolved: {why}")).with_state(CONFLICT)
}

/// A package file or lock of the wrong form, saying `why`. It is 38T07,
/// as what was written is not what is read.
pub fn malformed(why: &str) -> SqlError {
    changed(&format!("it is malformed: {why}"))
}
