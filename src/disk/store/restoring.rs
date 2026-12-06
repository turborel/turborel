//! \[DESIGN\] A space a restore makes (RULES.md D3591). A restore into a
//! store makes the database's space in place, as no object is ever renamed
//! and a move would put every object again. So the space is marked first,
//! by the object `-r`, and the mark is removed only once the database is
//! recovered, checkpointed and closed. An opener of a space so marked is
//! refused, so a restore cut short leaves no database any opener takes,
//! and the next restore into the directory removes it and begins anew.
//! The file system the restore works through claims the space it marked,
//! as it must to make the database's files there and to recover it.

use std::path::Path;

use super::keys::{self, DROPPING, RESTORING};
use super::moved::remove_space;
use super::space::{failed, newest};
use super::{Shared, StoreFileSystem, get_if, put_new};
use crate::error::{Code, Result, SqlError};
use crate::sync::lock;

/// Refuses the space of `dir`, named `name`, to an opener if a restore
/// into it was cut short, unless the restore making it is this file
/// system's.
///
/// # Errors
///
/// SQLCODE -915 if it is so marked, or the store cannot be read.
pub(super) fn whole(shared: &Shared, dir: &Path, name: &str) -> Result<()> {
    if get_if(shared, &keys::marked(name, RESTORING))?.is_none() {
        return Ok(());
    }
    let own = lock(&shared.restoring)?.contains(dir);
    if own {
        return Ok(());
    }
    Err(failed("open", dir, "RULES.md D3591: a restore into it was cut short, which a restore run again makes anew"))
}

impl StoreFileSystem {
    /// Makes the space of `dir` ready for a restore into it, as the module
    /// says. A space a restore or a removal left cut short is removed
    /// first.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a database is at `dir`; -915 if the store cannot be
    /// read or written.
    pub(super) fn mark_restore(&self, dir: &Path) -> Result<()> {
        let shared = &*self.shared;
        let name = keys::space_name(dir);
        let restoring = get_if(shared, &keys::marked(&name, RESTORING))?.is_some();
        let dropping = get_if(shared, &keys::marked(&name, DROPPING))?.is_some();
        if restoring || dropping {
            remove_space(shared, &name)?;
        }
        if newest(shared, &name)?.is_some() {
            return Err(SqlError::new(
                Code::Api,
                format!("[EXTENSION] RULES.md D162, D3591: {} is there already, and a restore makes a database anew", dir.display()),
            ));
        }
        lock(&shared.restoring)?.insert(dir.to_path_buf());
        // A mark there already is this restore's, put before a failure.
        put_new(shared, &keys::marked(&name, RESTORING), &[])?;
        Ok(())
    }

    /// Whether the space of `dir` is marked by a restore not yet whole.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read.
    pub(super) fn marked_restore(&self, dir: &Path) -> Result<bool> {
        Ok(get_if(&self.shared, &keys::marked(&keys::space_name(dir), RESTORING))?.is_some())
    }

    /// Removes the mark of a restore into `dir`, the database whole.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be written.
    pub(super) fn unmark_restore(&self, dir: &Path) -> Result<()> {
        self.shared.store.remove(&keys::marked(&keys::space_name(dir), RESTORING))?;
        lock(&self.shared.restoring)?.remove(dir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::space::Space;
    use super::*;
    use crate::backup::{BackupTarget, MemoryTarget};
    use crate::disk::store::StoreOptions;

    /// A file system over `store`, as each opener has its own.
    fn over(store: &Arc<dyn BackupTarget>) -> StoreFileSystem {
        let options = StoreOptions { cache_bytes: 1 << 20, local: Arc::new(crate::disk::memory::MemoryFileSystem::new()), budget: None };
        StoreFileSystem::new(Arc::clone(store), options).unwrap()
    }

    /// Verifies: [EXTENSION] RULES.md D3591, D3731. A space a restore
    /// marked is claimed by the file system making it and refused to
    /// another opener with SQLCODE -915, who sees the mark, until the
    /// restore ends, when any opener claims it.
    #[test]
    fn a_space_being_restored_is_refused_to_other_openers() {
        let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:restoring"));
        let dir = Path::new("/db");
        let (restorer, other) = (over(&store), over(&store));
        restorer.mark_restore(dir).unwrap();
        Space::claim(&restorer.shared, dir).unwrap();
        let refused = Space::claim(&other.shared, dir).err().unwrap();
        assert_eq!(refused.code, Code::Io);
        assert!(refused.msg.contains("cut short"), "{}", refused.msg);
        assert!(other.marked_restore(dir).unwrap(), "another opener sees the mark");
        restorer.unmark_restore(dir).unwrap();
        assert!(!other.marked_restore(dir).unwrap());
        Space::claim(&other.shared, dir).unwrap();
    }

    /// Verifies: [EXTENSION] RULES.md D3591. A restore whose file system
    /// went before its end leaves a space the next restore removes and
    /// begins anew, its manifests gone. A restore over a whole database is
    /// refused with SQLCODE -910, the database left as it was.
    #[test]
    fn a_restore_cut_short_is_begun_anew_and_a_database_is_kept() {
        let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("memory:restoring-again"));
        let dir = Path::new("/db");
        let cut = over(&store);
        cut.mark_restore(dir).unwrap();
        Space::claim(&cut.shared, dir).unwrap();
        drop(cut);
        let again = over(&store);
        again.mark_restore(dir).unwrap();
        assert_eq!(newest(&again.shared, &keys::space_name(dir)).unwrap(), None, "what was cut short is gone");
        Space::claim(&again.shared, dir).unwrap();
        again.unmark_restore(dir).unwrap();
        let refused = over(&store).mark_restore(dir).unwrap_err();
        assert_eq!(refused.code, Code::Api);
        assert!(refused.msg.contains("there already"), "{}", refused.msg);
        assert!(newest(&again.shared, &keys::space_name(dir)).unwrap().is_some(), "the database is kept");
    }
}
