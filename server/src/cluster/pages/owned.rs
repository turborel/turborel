//! \[EXTENSION\] The page node that owns a copy of a range being made in a
//! store (RULES.md D4082). Page nodes may share a store, and a copy as a
//! range is made in its space, marked until whole (RULES.md D3731). A
//! mark alone cannot say whether the copy is under way on another node or
//! was cut short by a crash, so a copy undoing what it finds marked could
//! remove another node's copy as it is made.
//!
//! So a copy first takes the range's ownership, an object at
//! `owning_path` naming the node, put as the store puts every object,
//! never over one there already. Of two nodes putting it, one finds the
//! other's and is refused. A node undoes a copy cut short only while it
//! owns the range, so only its own, and a copy that ends, made or given
//! up, lets the ownership go, so any node may then undo what it left. A
//! node's name is kept in its records, so a node started again knows its
//! own copies, and one with no records is named once for its process.
//!
//! Ownership has no lease. A lease runs out on a clock, and a node held
//! past it, as by a pause, would go on writing the space another took
//! over, which the store cannot refuse, as it checks no fencing token. A
//! copy left owned by a node gone for good is cleared by dropping the
//! range, which removes the ownership with the space.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use turborel::disk::store::space_name;
use turborel::error::{Code, Result, SqlError};

use super::Ranges;
use super::emptied::{read_text, write_text};

/// \[EXTENSION\] The name of the node's own name in its records.
const OWNER: &str = "owner";
/// \[DESIGN\] The name its own name is written at before it takes its
/// place.
const STAGED: &str = "owner.new";
/// \[DESIGN\] The most bytes of an ownership read, a name being sixteen
/// hexadecimal digits.
const NAME_BYTES: u32 = 64;

/// The name of the copies of a page node with no records, one for the
/// process, so a node started again within it knows its copies.
static PROCESS: OnceLock<String> = OnceLock::new();

/// \[EXTENSION\] The path whose space names the node owning a copy as
/// range `range`, beside the range's own, so it is kept in that range's
/// store (`stores.rs`).
pub fn owning_path(range: u64) -> PathBuf {
    PathBuf::from(format!("/turborel/range{range}.copying"))
}

/// The object naming the owner of a copy as range `range`.
fn object(range: u64) -> String {
    space_name(&owning_path(range))
}

/// A new name, sixteen hexadecimal digits of a nonce.
fn named() -> String {
    format!("{:016x}", turborel_replication::nonce())
}

/// The node's name at `path` not one (SQLCODE -916).
fn malformed(path: &Path) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[EXTENSION] RULES.md D4082: {} is no page node's name", path.display()))
}

impl Ranges {
    /// \[EXTENSION\] The node's name as the owner of copies, kept in its
    /// records, made there the first time, or its process's.
    ///
    /// # Errors
    ///
    /// As the records cannot be read or written; SQLCODE -916 if the name
    /// kept is no text.
    fn owner_name(&self) -> Result<String> {
        if let Some(name) = self.owner.get() {
            return Ok(name.clone());
        }
        let name = match &self.config.records {
            Some(dir) => {
                let path = dir.join(OWNER);
                if let Some(kept) = read_text(&path, malformed)? {
                    kept.trim().to_owned()
                } else {
                    let made = named();
                    write_text(&path, STAGED, &made)?;
                    made
                }
            }
            None => PROCESS.get_or_init(named).clone(),
        };
        Ok(self.owner.get_or_init(|| name).clone())
    }

    /// \[EXTENSION\] Takes the ownership of the copy as range `to`, as the
    /// module says. One the node holds already is its copy cut short.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if another node owns it; as the store fails.
    pub(super) fn own_copy(&self, to: u64) -> Result<()> {
        let name = self.owner_name()?;
        let key = object(to);
        let upload = self.store.begin(&key)?;
        if let Err(e) = self.store.write(upload, name.as_bytes()) {
            // The write's failure is what is told.
            let _ = self.store.abandon(upload);
            return Err(e);
        }
        let Err(put) = self.store.finish(upload) else { return Ok(()) };
        // The store never replaces an object, so one there is read to
        // learn whose it is, and a failure of another kind is told.
        let Ok(held) = self.store.read(&key, 0, NAME_BYTES) else { return Err(put) };
        if held == name.as_bytes() {
            return Ok(());
        }
        let owner = String::from_utf8_lossy(&held).into_owned();
        Err(SqlError::new(
            Code::Api,
            format!(
                "[EXTENSION] RULES.md D4082: range {to} is being copied by another page node, {owner}, or was left by it, which only it undoes, or a drop of the range"
            ),
        ))
    }

    /// \[EXTENSION\] Lets the ownership of the copy as range `to` go.
    ///
    /// # Errors
    ///
    /// As the store fails.
    pub(super) fn disown_copy(&self, to: u64) -> Result<()> {
        self.store.remove(&object(to))
    }
}
