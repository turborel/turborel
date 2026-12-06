//! \[EXTENSION\] The statements of a script of the family database (RULES.md D4160).

use super::{Cx, Script};
use crate::error::Result;

/// Adds the statements of the family to `script`.
///
/// # Errors
///
/// None yet.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    let _ = (cx, script);
    Ok(())
}
