//! The scheme of passwords by which a database's users sign in.

use crate::error::Result;

/// \[EXTENSION\] What makes a user's verifier of a password, an extension
/// point (RULES.md D43).
///
/// Its contract (RULES.md R-SAFE-3) is this. `verifier` returns bytes from
/// which no one can find the password sooner than by guessing it, made slow
/// to guess (D26). The authenticator of the same scheme checks a password
/// against them. It may take long, and never calls back into the database
/// (R-ERR-4).
pub trait Credentials: Send + Sync {
    /// Its name, for diagnostics.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has
    /// none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// The verifier of `password`, for the user `user`.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot make one, as when the system gives it no
    /// randomness.
    fn verifier(&self, user: &str, password: &str) -> Result<Vec<u8>>;
}
