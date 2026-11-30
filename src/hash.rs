//! \[DESIGN\] Hash functions (RULES.md D30). A `HashFunction` maps bytes to
//! a fixed-length `Digest`. The storage components use one to checksum what
//! they write. The function is pluggable, and a file records the `HashId`
//! it was written with, so it is read back with the same one.
//!
//! A digest is bytes in a fixed order, never a native integer, so a file
//! checksummed on one machine verifies on any other.
//!
//! xxHash's XXH3 and XXH64 are built in (`hash/xxhash.rs`, RULES.md D460).
//! They serve hash tables, filters, partitions, sketches and digests. The
//! hash functions every database has are XXH3-64, the default checksum,
//! XXH3-128 and the CRC family (`hash/crc.rs`), as `builtin` registers
//! them. XXH64 is no `HashFunction` of them. The cryptographic functions SHA-256,
//! SHA-512 and HMAC-SHA-256 are plug-ins on a vetted crate
//! (`turborel-aes`, RULES.md D26).

use std::sync::Arc;

use crate::error::{Code, Result, SqlError};

pub mod crc;
pub mod xxhash;

/// \[DESIGN\] The hash functions every database has. XXH3-64 comes first
/// as the default checksum (STORAGE.CHECKSUM, RULES.md D460), then
/// XXH3-128 and the CRCs.
pub fn builtin() -> Vec<Arc<dyn HashFunction>> {
    let xxh3: [Arc<dyn HashFunction>; 2] = [Arc::new(xxhash::Xxh3Hash), Arc::new(xxhash::Xxh128Hash)];
    xxh3.into_iter().chain(crc::builtin()).collect()
}

/// \[DESIGN\] The most bytes a digest holds, the 512 bits of SHA-512
/// (RULES.md D26). Every format that stores a digest has room for this
/// many. These are a block file's header (`disk/block/format.rs`) and a
/// pager file's header and meta slots (`disk/pager/format.rs`). A block's
/// and a page's trailer take the function's own `digest_len`, and a page's
/// body is the page less it.
pub const MAX_DIGEST_BYTES: usize = 64;

/// \[DESIGN\] The most bytes of the name of the key a keyed function is
/// keyed by (RULES.md D48), as a page's trailer and a file's header record
/// it. A keyring's key names are bounded so.
pub const MAX_KEY_NAME: usize = 64;

/// Bytes of a key name's field in a file format. The field is its length,
/// then `MAX_KEY_NAME` bytes.
pub const KEY_FIELD: usize = 1 + MAX_KEY_NAME;

/// A key name's field. It is its length, then its bytes, the rest zero. A
/// field of no name is empty. A name past `MAX_KEY_NAME` bytes is cut
/// there.
#[must_use]
pub fn key_field(name: Option<&str>) -> [u8; KEY_FIELD] {
    let mut field = [0_u8; KEY_FIELD];
    let name = name.unwrap_or_default().as_bytes();
    let len = name.len().min(MAX_KEY_NAME);
    field[0] = u8::try_from(len).unwrap_or(u8::MAX);
    if let Some(slot) = field.get_mut(1..1_usize.saturating_add(len)) {
        slot.copy_from_slice(name.get(..len).unwrap_or_default());
    }
    field
}

/// The key name a field written by `key_field` at `at` of `bytes` holds.
/// It is empty for none, and `None` if the field is malformed.
#[must_use]
pub fn read_key_field(bytes: &[u8], at: usize) -> Option<&str> {
    let len = usize::from(*bytes.get(at)?);
    if len > MAX_KEY_NAME {
        return None;
    }
    let from = at.checked_add(1)?;
    std::str::from_utf8(bytes.get(from..from.checked_add(len)?)?).ok()
}

/// The function that verifies a digest made by `hash`'s kind with the key
/// `name`. It is `hash` itself if it is not keyed or is keyed by that name,
/// else `hash` keyed by that name.
///
/// # Errors
///
/// SQLCODE -910 if `name` names a key `hash` cannot take.
pub fn verifier_of(hash: &Arc<dyn HashFunction>, name: &str) -> Result<Arc<dyn HashFunction>> {
    if !hash.keyed() || hash.key_name() == Some(name) { Ok(Arc::clone(hash)) } else { hash.keyed_by(name) }
}

/// \[DESIGN\] Identifies a hash function in file formats. An id, once given,
/// is never changed or reused, because a file written with it must always
/// be read with the same function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HashId(pub u32);

/// \[DESIGN\] The hash functions of plug-ins whose ids RULES.md D26 gives,
/// by name. So a file checksummed with one not registered says which.
const PLUGGED: [(HashId, &str); 3] = [(HashId(11), "SHA-256"), (HashId(12), "HMAC-SHA-256"), (HashId(13), "SHA-512")];

/// Hash function `id`, as a message names it. That is its id, and its name
/// if RULES.md D26 gives the id to a plug-in's.
pub fn described(id: HashId) -> String {
    match PLUGGED.iter().find(|(known, _)| *known == id) {
        Some((_, name)) => format!("{} ({name})", id.0),
        None => id.0.to_string(),
    }
}

/// The value of a hash function. It is `len` bytes, in the order the
/// function defines (little-endian for the CRC family). The default is
/// empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digest {
    bytes: [u8; MAX_DIGEST_BYTES],
    len: usize,
}

// Written out, because the standard library derives `Default` for arrays
// of at most 32 elements.
impl Default for Digest {
    fn default() -> Digest {
        Digest { bytes: [0; MAX_DIGEST_BYTES], len: 0 }
    }
}

impl Digest {
    /// The digest made of `bytes`, or `None` if there are more than
    /// `MAX_DIGEST_BYTES`.
    pub fn new(bytes: &[u8]) -> Option<Digest> {
        let mut digest = Digest { bytes: [0; MAX_DIGEST_BYTES], len: bytes.len() };
        digest.bytes.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(digest)
    }

    /// The first `len` bytes of `value` in little-endian order, or `None` if
    /// `len` is more than 8.
    pub fn from_le(value: u64, len: usize) -> Option<Digest> {
        Digest::new(value.to_le_bytes().get(..len)?)
    }

    /// Its bytes.
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or_default()
    }
}

/// \[DESIGN\] A hash function. It is an extension point (RULES.md D30). Its
/// contract follows (RULES.md R-SAFE-3), and the built-in functions' unit
/// tests check it.
/// * `id` is unique among the functions in use, and constant forever.
/// * `hash_parts` of several parts equals `hash` of their concatenation, so a
///   caller can hash a header and a payload without copying them together.
/// * The digest depends only on the bytes, and on what the function was
///   made with (a keyed one's key, RULES.md D26), never on the machine, and
///   always has `digest_len` bytes.
/// * Methods may be called from several threads at once (`Send + Sync`).
pub trait HashFunction: Send + Sync {
    /// Its id in file formats.
    fn id(&self) -> HashId;
    /// Its name, for messages.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// The bytes in each of its digests.
    fn digest_len(&self) -> usize;
    /// The digest of `parts`, concatenated.
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest;
    /// The digest of `data`.
    fn hash(&self, data: &[u8]) -> Digest {
        self.hash_parts(&[data])
    }
    /// \[DESIGN\] Whether its digests are made with a key of a keyring
    /// (RULES.md D48), as HMAC's are. A keyed function names the key with
    /// each digest a file keeps. So each is verified with the key it was
    /// made with (`keyed_by`) while the key changes. By default it is not
    /// keyed.
    fn keyed(&self) -> bool {
        false
    }
    /// The name of the key its digests are made with, of a keyed function.
    /// It has at most `MAX_KEY_NAME` bytes. By default there is none.
    fn key_name(&self) -> Option<&str> {
        None
    }
    /// Itself keyed by the key `name`, to verify digests made with it.
    /// By default it is refused, because the function is not keyed.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is not keyed, or `name` names no key it can take.
    fn keyed_by(&self, name: &str) -> Result<Arc<dyn HashFunction>> {
        Err(SqlError::new(Code::Api, format!("[DESIGN] {} is not keyed: it has no key {name:?}", self.name())))
    }
}

// Unit tests. Digests hold what they are given, and no more (RULES.md
// R-TEST-2).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D30. A digest keeps its bytes in order.
    /// One longer than `MAX_DIGEST_BYTES`, or a little-endian prefix longer
    /// than 8 bytes, is refused.
    #[test]
    fn digests_hold_their_bytes() {
        assert_eq!(Digest::new(&[1, 2, 3]).unwrap().as_bytes(), &[1, 2, 3]);
        assert_eq!(Digest::new(&[7; MAX_DIGEST_BYTES]).unwrap().as_bytes().len(), MAX_DIGEST_BYTES);
        assert!(Digest::new(&[0; MAX_DIGEST_BYTES + 1]).is_none());
        assert_eq!(Digest::from_le(0x0102_0304, 2).unwrap().as_bytes(), &[4, 3]);
        assert!(Digest::from_le(0, 9).is_none());
        assert_eq!(Digest::new(&[]).unwrap().as_bytes().len(), 0);
    }

    /// Verifies: [DESIGN] RULES.md D26, D30. A hash function a file names is
    /// described by its id, and by its name if the id is a plug-in's.
    #[test]
    fn hash_functions_are_described_by_id_and_known_name() {
        assert_eq!(described(HashId(12)), "12 (HMAC-SHA-256)");
        assert_eq!(described(HashId(11)), "11 (SHA-256)");
        assert_eq!(described(HashId(13)), "13 (SHA-512)");
        assert_eq!(described(HashId(9001)), "9001");
    }
}
