//! \[DESIGN\] The format of a block file (RULES.md D30). It is the same on
//! every platform, with every field little-endian at a fixed place.
//!
//! ```text
//! header (HEADER_LEN bytes):
//!   magic "TBBLOCKS" | version u16 | reserved u16 (0) | hash id u32 |
//!   requires u64 | optional u64 | stream u64 | database 16 bytes |
//!   encodings u32 | MAX_ENCODINGS encoding ids u32 (unused ones 0) |
//!   key name (length u8, MAX_KEY_NAME bytes) |
//!   digest of the bytes before it | zeros to HEADER_LEN
//! block, at its id (its byte offset):
//!   length u32 | digest of length and payload | payload | length u32
//! ```
//!
//! The digest's size is the hash function's. The payload is as the file's
//! encoding pipeline left it, and the digest covers it so. The length after
//! the payload lets a reader step back from the end of a block to its start.
//! The key name names the key of a keyed function that every digest of the
//! file is made with (RULES.md D48). It is empty for a function not keyed.
//! The features say what a reader must know to read the file
//! (`disk/features.rs`, RULES.md D1640), and the stream and database whose
//! log it is, if it is one (`owner.rs`, RULES.md D1641).

use std::path::Path;
use std::sync::Arc;

use super::super::earlier;
use super::super::encoding::{self, EncodingId, Pipeline};
use super::super::features::{BLOCK_KNOWS, FEATURES_BYTES, Features};
use super::owner::{OWNER_BYTES, Owner};
use crate::error::{Code, Result, SqlError};
use crate::hash::{HashFunction, HashId, KEY_FIELD, key_field, read_key_field, verifier_of};

/// Bytes of the file header; the first block starts here. Room for the
/// fields, a key name and a digest of up to `MAX_DIGEST_BYTES`, 512 bits.
pub const HEADER_LEN: u64 = 256;
/// `HEADER_LEN` as a buffer size.
pub(super) const HEADER_BYTES: usize = 256;
/// Identifies a block file.
const MAGIC: [u8; 8] = *b"TBBLOCKS";
/// The format this code writes and reads.
pub const FORMAT_VERSION: u16 = 1;
/// Where the header's fields start.
const VERSION_AT: usize = 8;
const HASH_AT: usize = 12;
const FEATURES_AT: usize = 16;
const OWNER_AT: usize = FEATURES_AT + FEATURES_BYTES;
const ENCODINGS_AT: usize = OWNER_AT + OWNER_BYTES;
const KEY_AT: usize = ENCODINGS_AT + encoding::ENCODINGS_FIELD;
const DIGEST_AT: usize = KEY_AT + KEY_FIELD;
/// Where a header made before the formats were settled kept its key's
/// name, before the feature sets and the owner were placed ahead of it
/// (`disk/earlier.rs`, RULES.md D1645).
const EARLIER_KEY_AT: usize = KEY_AT - FEATURES_BYTES - OWNER_BYTES;
// The header holds the widest digest, SHA-512's (RULES.md D26), before the
// first block.
const _: () = assert!(DIGEST_AT + crate::hash::MAX_DIGEST_BYTES <= HEADER_BYTES);
/// Bytes of a block's length field, before and after its payload.
pub(crate) const LEN_BYTES: usize = 4;

/// The `N` bytes of `bytes` at `at`, if there are that many.
fn field<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?).and_then(|b| <[u8; N]>::try_from(b).ok())
}

/// The little-endian `u32` at `at`.
pub(super) fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    field(bytes, at).map(u32::from_le_bytes)
}

/// The header of a new file checksummed with `hash`, its blocks encoded by
/// `pipeline`, declaring `features`, of `owner`'s log.
pub(super) fn header(hash: &dyn HashFunction, pipeline: &Pipeline, (features, owner): (Features, Owner)) -> Vec<u8> {
    let mut h = Vec::with_capacity(HEADER_BYTES);
    h.extend_from_slice(&MAGIC);
    h.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    h.extend_from_slice(&[0; 2]);
    h.extend_from_slice(&hash.id().0.to_le_bytes());
    h.extend_from_slice(&features.to_bytes());
    h.extend_from_slice(&owner.to_bytes());
    h.extend_from_slice(&encoding::ids_field(pipeline));
    h.extend_from_slice(&key_field(hash.key_name()));
    let digest = hash.hash(&h);
    h.extend_from_slice(digest.as_bytes());
    h.resize(HEADER_BYTES, 0);
    h
}

/// What a header names, after checking it.
pub(super) struct Header {
    /// The hash function, keyed as the header names.
    pub(super) hash: Arc<dyn HashFunction>,
    /// The ids of the encodings.
    pub(super) ids: Vec<EncodingId>,
    /// Whose log the file is, if it is one.
    pub(super) owner: Owner,
}

/// What a header names, after checking it.
///
/// # Errors
///
/// SQLCODE -916 if it is not a block file header of this format, its
/// digest is wrong, or it requires a feature this release does not know;
/// SQLCODE -910 if no function in `hashes` has its id.
pub(super) fn read_header(bytes: &[u8], hashes: &[Arc<dyn HashFunction>], path: &Path) -> Result<Header> {
    let corrupt = |why: &str| SqlError::new(Code::Corrupt, format!("[DESIGN] {} is not a block file: {why}", path.display()));
    if field::<8>(bytes, 0) != Some(MAGIC) {
        return Err(corrupt("its magic number is wrong"));
    }
    let version = field(bytes, VERSION_AT).map(u16::from_le_bytes);
    if version != Some(FORMAT_VERSION) {
        return Err(corrupt(&format!("its format version is {version:?}, and only {FORMAT_VERSION} is known")));
    }
    let id = HashId(le_u32(bytes, HASH_AT).unwrap_or_default());
    let hash = hashes.iter().find(|h| h.id() == id).ok_or_else(|| {
        SqlError::new(
            Code::Api,
            format!("[DESIGN] {} is checksummed with hash function {}, which is not given", path.display(), crate::hash::described(id)),
        )
    })?;
    let given = hash;
    let verified = read_key_field(bytes, KEY_AT).ok_or_else(|| corrupt("its key's name is malformed")).and_then(|name| {
        let hash = verifier_of(given, name)?;
        let stored = bytes.get(DIGEST_AT..DIGEST_AT.saturating_add(hash.digest_len()));
        if stored != Some(hash.hash(bytes.get(..DIGEST_AT).unwrap_or_default()).as_bytes()) {
            return Err(corrupt("its header fails its checksum"));
        }
        Ok(hash)
    });
    // [DESIGN] RULES.md D1645. A header of the earlier layout is told so.
    let hash = verified.map_err(|e| earlier::refused(bytes, (given, EARLIER_KEY_AT), path).unwrap_or(e))?;
    // [DESIGN] RULES.md D1640. Checked once the digest holds, so a bit
    // refused is one a writer set, not damage.
    let features = Features::from_bytes(bytes.get(FEATURES_AT..).unwrap_or_default()).unwrap_or_default();
    features.check(BLOCK_KNOWS, &format!("block file {}", path.display()))?;
    let owner = Owner::from_bytes(bytes.get(OWNER_AT..).unwrap_or_default()).unwrap_or_default();
    let ids = encoding::read_ids_field(bytes.get(ENCODINGS_AT..KEY_AT).unwrap_or_default())
        .ok_or_else(|| corrupt("its list of encodings is malformed"))?;
    Ok(Header { hash, ids, owner })
}

/// The bytes of a block holding `payload`, checksummed with `hash`.
///
/// # Errors
///
/// SQLCODE -910 if the payload is longer than `max`.
pub(super) fn frame(hash: &dyn HashFunction, payload: &[u8], max: u32) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(frame_len(payload.len(), hash.digest_len()));
    frame_into(hash, payload, max, &mut out)?;
    Ok(out)
}

/// As `frame`, the block's bytes added to the end of `out`. Blocks
/// appended together are framed into one buffer and written at once
/// (`BlockFile::append_all`).
///
/// # Errors
///
/// As `frame`; `out` is then unchanged.
pub(super) fn frame_into(hash: &dyn HashFunction, payload: &[u8], max: u32, out: &mut Vec<u8>) -> Result<()> {
    let len = u32::try_from(payload.len()).ok().filter(|&n| n <= max).ok_or_else(|| {
        SqlError::new(Code::Api, format!("[DESIGN] a block of {} bytes is longer than the limit of {max}", payload.len()))
    })?;
    let len_bytes = len.to_le_bytes();
    let digest = hash.hash_parts(&[&len_bytes, payload]);
    out.extend_from_slice(&len_bytes);
    out.extend_from_slice(digest.as_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&len_bytes);
    Ok(())
}

/// The bytes of a block whose payload has `len` bytes.
pub(super) fn frame_len(len: usize, digest_len: usize) -> usize {
    LEN_BYTES.saturating_mul(2).saturating_add(digest_len).saturating_add(len)
}

/// Whether `rest`, the bytes after a block's prefix (`len` and `digest`),
/// holds a payload of `len` bytes that matches the digest and is followed
/// by the same length.
pub(super) fn verify(hash: &dyn HashFunction, len: u32, digest: &[u8], rest: &[u8]) -> bool {
    let payload_len = usize::try_from(len).unwrap_or(usize::MAX);
    let Some(payload) = rest.get(..payload_len) else { return false };
    le_u32(rest, payload_len) == Some(len) && hash.hash_parts(&[&len.to_le_bytes(), payload]).as_bytes() == digest
}

// Unit tests of a header of the earlier layout (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::crc::{CRC32_ISCSI, Crc};

    /// Verifies: [DESIGN] RULES.md D1645. A block file's header as it was
    /// written before the formats were settled, its encodings straight
    /// after its hash's id and its digest whole there, is refused with
    /// SQLCODE -916 naming the file and saying it was made before the
    /// formats were settled. A header of this layout damaged is still
    /// refused as failing its checksum, and one whole reads.
    #[test]
    fn a_header_of_the_earlier_layout_is_refused_as_made_before() {
        let crc: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let path = Path::new("catalog.0");
        let mut earlier = Vec::new();
        earlier.extend_from_slice(&MAGIC);
        earlier.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        earlier.extend_from_slice(&[0; 2]);
        earlier.extend_from_slice(&crc.id().0.to_le_bytes());
        earlier.extend_from_slice(&encoding::ids_field(&Pipeline::none()));
        earlier.extend_from_slice(&key_field(None));
        let digest = crc.hash(&earlier);
        earlier.extend_from_slice(digest.as_bytes());
        earlier.resize(HEADER_BYTES, 0);
        let refused = read_header(&earlier, std::slice::from_ref(&crc), path).err().unwrap();
        assert_eq!(refused.code, Code::Corrupt);
        assert!(refused.msg.contains("catalog.0") && refused.msg.contains("made before the version-1 formats"), "{}", refused.msg);
        let mut damaged = header(&*crc, &Pipeline::none(), (Features::NONE, Owner::NONE));
        damaged[ENCODINGS_AT] ^= 1;
        assert!(read_header(&damaged, std::slice::from_ref(&crc), path).err().unwrap().msg.contains("fails its checksum"));
        let whole = header(&*crc, &Pipeline::none(), (Features::NONE, Owner::NONE));
        assert!(read_header(&whole, &[crc], path).is_ok());
    }
}
