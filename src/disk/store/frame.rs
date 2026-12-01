//! \[DESIGN\] How every object of a store is framed (RULES.md D1532). An
//! object is its kind, the format of the store's objects, its body, and a
//! digest of all before it by XXH3-64, little-endian. So damage to an
//! object, or an object of another kind where one is looked for, is found
//! where it is read, whatever its body holds.
//!
//! ```text
//! object: kind u8, format u8 (STORE_FORMAT), body, digest u64
//! ```

use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64;

/// \[DESIGN\] The format of a store's objects (RULES.md D1532).
pub const STORE_FORMAT: u8 = 1;
/// The bytes of an object's kind and format, before its body.
const HEAD: usize = 2;
/// The bytes of an object's digest, after its body.
const DIGEST: usize = 8;

/// The codes of the kinds of objects, in format 1, never reused.
mod codes {
    /// A manifest's.
    pub(super) const MANIFEST: u8 = 1;
    /// A chunk's.
    pub(super) const CHUNK: u8 = 2;
    /// A leaf's.
    pub(super) const LEAF: u8 = 3;
    /// A root's.
    pub(super) const ROOT: u8 = 4;
    /// A checkpoint's.
    pub(super) const CHECKPOINT: u8 = 5;
    /// A copy's descriptor's.
    pub(super) const DESCRIPTOR: u8 = 6;
}

/// \[DESIGN\] The kinds of a store's objects, by the codes they are
/// framed with. A code is never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framed {
    /// A manifest.
    Manifest,
    /// A chunk of a file's bytes.
    Chunk,
    /// A leaf of a file's tree.
    Leaf,
    /// A root of a large file's tree.
    Root,
    /// A checkpoint.
    Checkpoint,
    /// What a copy branched from.
    Descriptor,
}

impl Framed {
    /// Its code.
    fn code(self) -> u8 {
        match self {
            Framed::Manifest => codes::MANIFEST,
            Framed::Chunk => codes::CHUNK,
            Framed::Leaf => codes::LEAF,
            Framed::Root => codes::ROOT,
            Framed::Checkpoint => codes::CHECKPOINT,
            Framed::Descriptor => codes::DESCRIPTOR,
        }
    }

    /// Its name, for messages.
    fn name(self) -> &'static str {
        match self {
            Framed::Manifest => "a manifest",
            Framed::Chunk => "a chunk",
            Framed::Leaf => "a leaf",
            Framed::Root => "a root",
            Framed::Checkpoint => "a checkpoint",
            Framed::Descriptor => "a copy's descriptor",
        }
    }
}

/// `body` framed as an object of `kind`.
pub(crate) fn frame(kind: Framed, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len().saturating_add(HEAD).saturating_add(DIGEST));
    out.push(kind.code());
    out.push(STORE_FORMAT);
    out.extend_from_slice(body);
    let digest = xxh3_64(&out);
    out.extend_from_slice(&digest.to_le_bytes());
    out
}

/// The refusal of object `name` as damaged, for `why`.
pub(crate) fn damaged(name: &str, why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] RULES.md D1532: the store's object {name} is damaged: {why}"))
}

/// The body of object `name`, `bytes`, if it is a whole object of `kind`.
///
/// # Errors
///
/// SQLCODE -916 if it is cut short, fails its digest, or is of another
/// kind or format.
pub(crate) fn unframe<'a>(kind: Framed, name: &str, bytes: &'a [u8]) -> Result<&'a [u8]> {
    let split = bytes.len().checked_sub(DIGEST).filter(|n| *n >= HEAD).ok_or_else(|| damaged(name, "it is cut short"))?;
    let (framed, digest) = bytes.split_at(split);
    let stored = <[u8; DIGEST]>::try_from(digest).map(u64::from_le_bytes).map_err(|_| damaged(name, "it has no digest"))?;
    if xxh3_64(framed) != stored {
        return Err(damaged(name, "its digest does not match"));
    }
    let (head, body) = framed.split_at(HEAD);
    if head != [kind.code(), STORE_FORMAT] {
        return Err(damaged(name, &format!("it is not {} of format {STORE_FORMAT}", kind.name())));
    }
    Ok(body)
}

// Unit tests of the framing (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1532. An object reads back as framed,
    /// and one cut short, of a flipped byte, or of another kind, is refused
    /// with SQLCODE -916.
    #[test]
    fn objects_check_themselves() {
        let object = frame(Framed::Leaf, b"body");
        assert_eq!(unframe(Framed::Leaf, "x", &object).unwrap(), b"body");
        let mut flipped = object.clone();
        flipped[3] ^= 1;
        for bad in [object[..object.len() - 1].to_vec(), flipped, vec![1, 2]] {
            assert_eq!(unframe(Framed::Leaf, "x", &bad).unwrap_err().code, Code::Corrupt);
        }
        assert_eq!(unframe(Framed::Root, "x", &object).unwrap_err().code, Code::Corrupt);
    }
}
