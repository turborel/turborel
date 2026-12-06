//! \[EXTENSION\] The spaces a range reads the objects of (RULES.md D3732,
//! D3928): its own and, if it is a copy, its parent's and theirs, as far
//! as the copies go. Each copy is made of a range that is there, so the
//! chain of parents ends. A chain that comes back to a space named
//! already is damaged, and is refused rather than followed for ever.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use turborel::disk::io::FileSystem;
use turborel::disk::store::space_name;
use turborel::error::Result;

use super::refused;

/// The spaces whose objects the range at `path` of `fs` reads.
///
/// # Errors
///
/// SQLCODE -910 if `fs` keeps no versions, or the copies loop; as the
/// store's descriptors cannot be read.
pub(super) fn spaces_of(fs: &Arc<dyn FileSystem>, path: &Path) -> Result<Vec<String>> {
    let versions = fs.versions().ok_or_else(|| refused("the range's file system keeps no versions"))?;
    followed(path, |at| Ok(versions.copy_of(at)?.map(|of| of.descriptor.parent)))
}

/// The spaces of `path` and of each parent `parent_of` gives in turn.
fn followed(path: &Path, mut parent_of: impl FnMut(&Path) -> Result<Option<PathBuf>>) -> Result<Vec<String>> {
    let mut spaces = vec![space_name(path)];
    let mut at = path.to_path_buf();
    while let Some(parent) = parent_of(&at)? {
        let space = space_name(&parent);
        if spaces.contains(&space) {
            return Err(refused(&format!("the copies of {} come back to {space}", path.display())));
        }
        spaces.push(space);
        at = parent;
    }
    Ok(spaces)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// The parents of `chain`, each of the one before it, as a store's
    /// descriptors tell them.
    fn parents(chain: &[PathBuf]) -> BTreeMap<PathBuf, PathBuf> {
        chain.windows(2).filter_map(|w| Some((w.first()?.clone(), w.get(1)?.clone()))).collect()
    }

    /// Verifies: [EXTENSION] RULES.md D3732, D3928. A copy of a copy is
    /// followed to its first parent however deep it is, past the 64 copies
    /// it was cut off at. A chain that comes back to a space is refused.
    /// Regression test (R-TEST-7). A range 65 copies deep was refused the
    /// objects of its oldest parents.
    #[test]
    fn a_copys_parents_are_followed_to_the_first() {
        let chain: Vec<PathBuf> = (1_u32..=100).map(|n| PathBuf::from(format!("/turborel/range{n}"))).collect();
        let parent_of = parents(&chain);
        let spaces = followed(&chain[0], |at| Ok(parent_of.get(at).cloned())).unwrap();
        assert_eq!(spaces.len(), 100);
        assert_eq!(spaces.last(), Some(&space_name(&chain[99])));
        let mut looped = parent_of.clone();
        looped.insert(chain[99].clone(), chain[3].clone());
        let e = followed(&chain[0], |at| Ok(looped.get(at).cloned())).unwrap_err();
        assert_eq!(e.sqlcode(), -910_i32, "{}", e.msg);
    }
}
