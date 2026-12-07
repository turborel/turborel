//! \[DESIGN\] What an offline command on a stopped member's directory
//! leaves for its node to do as it next starts (RULES.md D2910, D2914).
//! A replicated database's catalog is changed only through its group's
//! log, and a member's journal is read only as its database opens. So
//! `turboreld user recover` and `turboreld alone` write a request in the
//! directory, and the node takes it up once it runs.
//!
//! * `owner-recovery` holds the owner's new verifier, and once the node
//!   started the verifier its database held for the owner then, before
//!   it caught up. The node has the group's primary log the change
//!   (`replication/owner.rs`).
//! * `alone` asks the node to start as a new group of one (`Vr::taken_out`).
//! * `replica-closed` is left by the node itself as it stops cleanly, and
//!   taken as it next starts, so its replica made again is not held while
//!   it rejoins (RULES.md D4144).
//!
//! A request is written whole beside its name, synced, then renamed into
//! place and the directory synced, so a crash leaves it whole or not
//! there. It is removed once done.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use turborel::bytes::{Put, Reader};
use turborel::disk::io::{Durability, FileSystem, OpenMode};
use turborel::error::Result;

/// \[DESIGN\] The request of an owner recovery, and the request to start
/// as a new group of one, in a member's directory. Each is the node's own,
/// so an export leaves it behind (RULES.md D3510).
pub use turborel::db::export::{ALONE_REQUEST, CLOSED_MARK, OWNER_RECOVERY_REQUEST};
/// \[DESIGN\] What a request is written as before it is renamed into place.
const WRITING: &str = ".writing";
/// \[DESIGN\] The format of an owner recovery's request, its first byte.
/// It stays 1, changed in place.
const FORMAT: u8 = 1;
/// What a request's fields are called in errors.
const REQUEST: &str = "owner recovery request";
/// \[DESIGN\] The bytes an `alone` request holds, its format.
const ALONE_BYTES: [u8; 1] = [FORMAT];

/// \[DESIGN\] An owner recovery staged (RULES.md D2910, D2912).
#[derive(Clone, PartialEq, Eq)]
pub struct Staged {
    /// The owner's new verifier.
    pub verifier: Vec<u8>,
    /// The verifier the member's database held for the owner as its node
    /// started after the request was written, before it caught up from
    /// its group's log, none before (RULES.md D3560). The new one replaces
    /// only that one.
    pub expected: Option<Vec<u8>>,
}

impl std::fmt::Debug for Staged {
    /// Never a verifier.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Staged(expected: {})", self.expected.is_some())
    }
}

impl Staged {
    /// As the request holds it, its format, whether the expected verifier
    /// is known and if so it, then the new verifier.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![FORMAT];
        out.put_u8(u8::from(self.expected.is_some()));
        if let Some(expected) = &self.expected {
            out.put_bytes(expected);
        }
        out.put_bytes(&self.verifier);
        out
    }

    /// As `encode` wrote it.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is malformed or of another format.
    fn decode(bytes: &[u8]) -> Result<Staged> {
        let mut r = Reader::new(bytes, REQUEST);
        if r.u8()? != FORMAT {
            return Err(r.corrupt("it is of no format known"));
        }
        let expected = match r.u8()? {
            0 => None,
            1 => Some(r.bytes()?.to_vec()),
            _ => return Err(r.corrupt("its flag is neither 0 nor 1")),
        };
        let verifier = r.bytes()?.to_vec();
        r.finish()?;
        Ok(Staged { verifier, expected })
    }
}

/// The path of the request `name` in `dir`.
fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

/// Writes `bytes` as the request `name` in `dir`, whole or not at all.
pub(super) fn write(fs: &Arc<dyn FileSystem>, dir: &Path, (name, bytes): (&str, &[u8])) -> Result<()> {
    let writing = path(dir, &format!("{name}{WRITING}"));
    if fs.exists(&writing)? {
        fs.remove(&writing)?;
    }
    let file = fs.open(&writing, OpenMode::CreateNew)?;
    file.write_all_at(bytes, 0)?;
    file.sync(Durability::Full)?;
    drop(file);
    fs.rename(&writing, &path(dir, name))?;
    fs.sync_dir(dir)
}

/// The request `name` in `dir`, if there is one.
pub(super) fn read(fs: &Arc<dyn FileSystem>, dir: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let at = path(dir, name);
    if !fs.exists(&at)? {
        return Ok(None);
    }
    let file = fs.open(&at, OpenMode::ReadOnly)?;
    let mut bytes = vec![0_u8; usize::try_from(file.size()?).unwrap_or(usize::MAX)];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(Some(bytes))
}

/// \[DESIGN\] Removes the request `name` from `dir`, if it is there, and
/// syncs the directory, so it is not done again after a crash.
///
/// # Errors
///
/// SQLCODE -915 if it cannot be removed.
pub fn remove(fs: &Arc<dyn FileSystem>, dir: &Path, name: &str) -> Result<()> {
    let at = path(dir, name);
    if fs.exists(&at)? {
        fs.remove(&at)?;
        fs.sync_dir(dir)?;
    }
    Ok(())
}

/// \[DESIGN\] Stages an owner recovery of `verifier` in `dir`, in place of
/// any staged before, its expected verifier not yet known (RULES.md D2910).
///
/// # Errors
///
/// SQLCODE -915 if it cannot be written.
pub fn stage_owner_recovery(fs: &Arc<dyn FileSystem>, dir: &Path, verifier: &[u8]) -> Result<()> {
    let staged = Staged { verifier: verifier.to_vec(), expected: None };
    write(fs, dir, (OWNER_RECOVERY_REQUEST, &staged.encode()))
}

/// \[DESIGN\] The owner recovery staged in `dir`, if any.
///
/// # Errors
///
/// SQLCODE -915 if it cannot be read, and -916 if it is malformed.
pub fn staged_owner_recovery(fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<Option<Staged>> {
    read(fs, dir, OWNER_RECOVERY_REQUEST)?.map(|bytes| Staged::decode(&bytes)).transpose()
}

/// \[DESIGN\] Writes `staged` again in `dir`, as its expected verifier
/// became known (RULES.md D2912, D3560).
///
/// # Errors
///
/// SQLCODE -915 if it cannot be written.
pub fn restage_owner_recovery(fs: &Arc<dyn FileSystem>, dir: &Path, staged: &Staged) -> Result<()> {
    write(fs, dir, (OWNER_RECOVERY_REQUEST, &staged.encode()))
}

/// \[DESIGN\] Asks the node of `dir` to start as a new group of one
/// (RULES.md D2914).
///
/// # Errors
///
/// SQLCODE -915 if it cannot be written.
pub fn stage_alone(fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<()> {
    write(fs, dir, (ALONE_REQUEST, &ALONE_BYTES))
}

/// \[DESIGN\] Whether the node of `dir` is asked to start as a new group of
/// one.
///
/// # Errors
///
/// SQLCODE -915 if it cannot be looked for.
pub fn asked_alone(fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<bool> {
    fs.exists(&path(dir, ALONE_REQUEST))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2912. A staged recovery reads back as
    /// written, with and without its expected verifier, and one of another
    /// format, cut short or of a flag neither 0 nor 1 is refused as
    /// corrupt.
    #[test]
    fn a_staged_recovery_reads_back() {
        let first = Staged { verifier: b"new".to_vec(), expected: None };
        let known = Staged { verifier: b"new".to_vec(), expected: Some(b"old".to_vec()) };
        assert_eq!(Staged::decode(&first.encode()).unwrap(), first);
        assert_eq!(Staged::decode(&known.encode()).unwrap(), known);
        let mut other = known.encode();
        other[0] = 2;
        let mut flagged = known.encode();
        flagged[1] = 2;
        let mut short = known.encode();
        short.pop();
        for bytes in [other, flagged, short] {
            assert_eq!(Staged::decode(&bytes).unwrap_err().sqlcode(), -916_i32);
        }
        assert_eq!(format!("{known:?}"), "Staged(expected: true)", "no verifier shown");
    }
}
