//! \[DESIGN\] Files made before the version-1 formats were settled
//! (RULES.md D1645). A block file's and a pager file's headers took their
//! feature sets, and a block file's its owner, in place, at version 1,
//! before the first release. A file made before then still says version 1,
//! so its version does not tell it apart. Its header's digest does. The
//! digest of such a file holds where its earlier layout kept it, over the
//! fields before it, and fails where this layout keeps it.
//!
//! So a header that fails its digest, or whose key's name is malformed,
//! is tried in its earlier layout before it is called damaged. If it holds
//! there, the file is refused naming it and saying it was made before the
//! formats were settled, so the database is made again. Nothing of it is
//! read past its header, and nothing is changed. A file this layout wrote
//! never pays for the check, as its digest holds.

use std::path::Path;
use std::sync::Arc;

use crate::error::{Code, SqlError};
use crate::hash::{HashFunction, KEY_FIELD, read_key_field, verifier_of};

/// The refusal of the file at `path`, if its header `bytes` hold as the
/// earlier layout wrote them, its key's name at `key_at` and its digest by
/// `hash` right after, over the bytes before it.
pub(crate) fn refused(bytes: &[u8], (hash, key_at): (&Arc<dyn HashFunction>, usize), path: &Path) -> Option<SqlError> {
    let name = read_key_field(bytes, key_at)?;
    let verifier = verifier_of(hash, name).ok()?;
    let digest_at = key_at.checked_add(KEY_FIELD)?;
    let stored = bytes.get(digest_at..digest_at.checked_add(verifier.digest_len())?)?;
    (stored == verifier.hash(bytes.get(..digest_at)?).as_bytes()).then(|| {
        SqlError::new(
            Code::Corrupt,
            format!(
                "[DESIGN] RULES.md D1645: {} was made before the version-1 formats were settled, and this release does not read it; make the database again and load its data into it",
                path.display()
            ),
        )
    })
}
