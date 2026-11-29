//! Unit tests of the built-in functions of VECTOR (RULES.md D93).

use super::*;
use crate::catalog::MemoryCatalog;
use crate::functions::{AggregateFunction, ScalarFunction};

/// Verifies: [EXTENSION] RULES.md D93. Every built-in function and
/// aggregate of VECTOR is registered under its name. `vector_functions`
/// sets aside what the registry says when it adds them, so this test is
/// what shows that no name of theirs is refused.
#[test]
fn every_vector_function_is_registered() {
    let st = State::with_builtins(Box::new(MemoryCatalog::default()));
    for f in crate::vector::functions_with(&st.vectors.metrics()) {
        let name = f.name().to_string();
        assert!(st.functions.scalar(&name).is_some(), "{name} is not registered");
    }
    for f in crate::vector::aggregates() {
        let name = f.name().to_string();
        assert!(st.functions.aggregate(&name).is_some(), "{name} is not registered");
    }
}
