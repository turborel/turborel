//! A check that a wrapper of the vector `Engine` forwards every method of
//! it (RULES.md D1495, D1584). `Deferred` opens an engine on first use and
//! wraps it. A method the trait gains with a default body compiles on the
//! wrapper unforwarded, and then answers with the default in place of the
//! engine's, as the structure's log once did. Rust cannot check this, so
//! the test reads both from the source and compares their methods.

use std::collections::BTreeSet;

/// The text of the block that begins at the first `{` after `head` in
/// `text`, through its matching `}`.
fn block<'a>(text: &'a str, head: &str) -> Option<&'a str> {
    let begun = text.find(head)?;
    let rest = text.get(begun..)?;
    let open = rest.find('{')?;
    let mut depth = 0_usize;
    for (at, c) in rest.char_indices().skip_while(|(at, _)| *at < open) {
        match c {
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return rest.get(open..=at);
                }
            }
            _ => {}
        }
    }
    None
}

/// The names of the methods `block` declares, each line beginning `fn`.
fn methods(block: &str) -> BTreeSet<String> {
    block
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("fn "))
        .filter_map(|rest| rest.split(['(', '<']).next())
        .map(str::to_owned)
        .collect()
}

/// The methods of the trait in `trait_text` begun by `trait_head` that the
/// impl in `impl_text` begun by `impl_head` does not declare, or none if
/// either is not found.
fn unforwarded(trait_text: &str, trait_head: &str, (impl_text, impl_head): (&str, &str)) -> Option<Vec<String>> {
    let declared = methods(block(trait_text, trait_head)?);
    let forwarded = methods(block(impl_text, impl_head)?);
    Some(declared.difference(&forwarded).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::workspace_root;

    /// The trait's head and its wrapper's.
    const ENGINE: &str = "pub(crate) trait Engine";
    /// The head of `Deferred`'s impl of it.
    const DEFERRED: &str = "impl<E: Engine> Engine for Deferred<E>";

    /// Verifies: [DESIGN] RULES.md D1495, D1584. `Deferred` declares every
    /// method of the vector `Engine` trait, so none answers with the
    /// trait's default in place of its engine's.
    #[test]
    fn deferred_forwards_every_engine_method() {
        let root = workspace_root();
        let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_default();
        let (engine, deferred) = (read("src/index/vector/index/engine.rs"), read("src/index/vector/deferred.rs"));
        let missing = unforwarded(&engine, ENGINE, (&deferred, DEFERRED));
        assert_eq!(missing, Some(Vec::new()), "methods of Engine that Deferred does not forward");
    }

    /// Verifies: [TOOL] R-TOOL-2, R-TEST-2. A method a wrapper leaves out is named,
    /// and a trait or impl not found gives none, so the check cannot pass
    /// by finding nothing.
    #[test]
    fn a_method_left_out_is_named() {
        let traits = "pub(crate) trait T {\n    fn a(&self);\n    fn b<X>(&self) -> u8 {\n        0\n    }\n}\n";
        let impls = "impl T for W {\n    fn a(&self) {}\n}\n";
        assert_eq!(unforwarded(traits, "pub(crate) trait T", (impls, "impl T for W")), Some(vec!["b".to_owned()]));
        assert_eq!(unforwarded(traits, "pub(crate) trait U", (impls, "impl T for W")), None);
        assert_eq!(unforwarded(traits, "pub(crate) trait T", (impls, "impl T for V")), None);
    }
}
