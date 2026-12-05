//! \[DESIGN\] The format of a pager file (RULES.md D30). It is the same on
//! every platform, with every field little-endian, at a fixed place.
//!
//! ```text
//! header, three 4 KiB sectors in as many whole pages as hold them:
//!   at 0:    magic "TBPAGES\0" | version u16 | reserved u16 | hash id u32 |
//!            page size u32 | reserved u32 | requires u64 | optional u64 |
//!            encodings u32 |
//!            MAX_ENCODINGS encoding ids u32 (unused ones 0) |
//!            key name (length u8, MAX_KEY_NAME bytes) |
//!            digest of the bytes before it
//!   at 4096 and 8192, two meta slots, written in turn by `sync`:
//!            sequence u64 | pages u64 | first trunk page u64 |
//!            key name | digest
//! page n, at offset (header pages + n) * page size, where the header
//! pages are 3 of 4 KiB, 2 of 8 KiB and 1 of a larger page:
//!   body | version u64 | page number u64 |
//!   key name, of a keyed hash function | digest of the bytes before it
//! bodies, by kind (byte 0):
//!   data:      kind | 3 reserved | extents u32 | content length u64 |
//!              first directory u64 | encodings u32 | MAX_ENCODINGS ids |
//!              (start u64, count u64)* | content
//!   overflow:  kind | 7 reserved | content
//!   directory, trunk:
//!              kind | 3 reserved | entries u32 | next page u64 | (start u64, count u64)*
//! ```
//!
//! A data page's content is as the pipeline its ids name left it
//! (`named.rs`). A scratch file's content begins with a byte naming which
//! of the pipelines it was written through encoded it (`live.rs`).
//!
//! The header names the encodings and key the file was made with. Once the
//! file is settled in others, its fields alone are written again, naming
//! those every page is in (`formats.rs`).
//!
//! A key name is a keyed function's, and the digest beside it is verified
//! by it. A function not keyed leaves it empty in the header and meta
//! slots, and absent from pages.
//!
//! A data page lists the first `INLINE_EXTENTS` extents of its overflow
//! itself, so most overflowing content needs no directory page.
//! Directories list the rest. A trunk lists free runs. `NONE` stands for no
//! page. A body of all zeros, never written, is a new data page with no
//! content.

use std::path::Path;
use std::sync::Arc;

use super::super::earlier;
use super::super::encoding::{self, EncodingId, Pipeline};
use super::super::features::{FEATURES_BYTES, Features, PAGER_KNOWS};
use super::{Extent, PageId};
use crate::error::{Code, Result, SqlError};
use crate::hash::{HashFunction, HashId, KEY_FIELD, MAX_DIGEST_BYTES, key_field, read_key_field, verifier_of};

/// Identifies a pager file.
const MAGIC: [u8; 8] = *b"TBPAGES\0";
/// The format this code writes and reads.
pub const FORMAT_VERSION: u16 = 1;
/// Where the header's fields start.
const VERSION_AT: usize = 8;
const HASH_AT: usize = 12;
const PAGE_SIZE_AT: usize = 16;
/// Where the features are, after the reserved u32 (RULES.md D1640).
const FEATURES_AT: usize = 24;
const ENCODINGS_AT: usize = FEATURES_AT + FEATURES_BYTES;
const KEY_AT: usize = ENCODINGS_AT + encoding::ENCODINGS_FIELD;
const DIGEST_AT: usize = KEY_AT + KEY_FIELD;
/// Where a header made before the formats were settled kept its key's
/// name, before the feature sets were placed ahead of it
/// (`disk/earlier.rs`, RULES.md D1645).
const EARLIER_KEY_AT: usize = KEY_AT - FEATURES_BYTES;
/// \[DESIGN\] The largest disk sector in common use, the 4 KiB of the
/// Advanced Format. A drive writes a sector whole or not at all, and a
/// write that spans two may tear between them. So the header's fields and
/// each meta slot take a sector of their own.
const SECTOR: usize = 4096;
/// Where the two meta slots start, each in a sector of its own. A torn
/// write of one leaves the other and the header's fields whole.
pub(super) const META_AT: [usize; 2] = [SECTOR, 2 * SECTOR];
/// Bytes of the header, the sector of its fields and those of the two
/// meta slots.
pub(super) const HEADER_BYTES: usize = 3 * SECTOR;
/// Where a meta slot's sequence, page count and first trunk page start,
/// each a little-endian u64.
const META_SEQUENCE_AT: usize = 0;
const META_PAGES_AT: usize = 8;
const META_TRUNK_AT: usize = 16;
/// Bytes of a meta slot's fields before its digest. The numbers come
/// first, then the key name.
const META_NUMBERS: usize = META_TRUNK_AT + size_of::<u64>();
const META_FIELDS: usize = META_NUMBERS + KEY_FIELD;
// The header and each meta slot hold the widest digest, SHA-512's
// (RULES.md D26), each within its own sector.
const _: () = assert!(DIGEST_AT + MAX_DIGEST_BYTES <= META_AT[0]);
const _: () = assert!(META_AT[0] + META_FIELDS + MAX_DIGEST_BYTES <= META_AT[1]);
const _: () = assert!(META_AT[1] + META_FIELDS + MAX_DIGEST_BYTES <= HEADER_BYTES);
/// Bytes of the page number in a page's trailer.
pub(super) const PAGE_NUMBER_BYTES: usize = 8;
/// Bytes of the page's version in its trailer, before its number
/// (`version.rs`, RULES.md D1642).
pub(super) const VERSION_BYTES: usize = 8;
/// Bytes of a trailer before its key name, its version and its number.
pub(super) const TRAILER_NUMBERS: usize = VERSION_BYTES + PAGE_NUMBER_BYTES;
/// No page.
pub(super) const NONE: u64 = u64::MAX;

/// The kinds of page body.
pub(super) const KIND_NEW: u8 = 0;
pub(super) const KIND_DATA: u8 = 1;
pub(super) const KIND_OVERFLOW: u8 = 2;
pub(super) const KIND_DIRECTORY: u8 = 3;
pub(super) const KIND_TRUNK: u8 = 4;
/// Bytes before the content of a data page, of an overflow page, and
/// before the entries of a directory or trunk page.
pub(super) const DATA_HEADER: usize = 24 + encoding::ENCODINGS_FIELD;
pub(super) const OVERFLOW_HEADER: usize = 8;
pub(super) const LIST_HEADER: usize = 16;
/// Bytes of a directory or trunk entry.
pub(super) const ENTRY: usize = 16;
/// \[DESIGN\] Overflow extents a data page lists itself. That is enough for
/// content allocated in a few runs, without spending a directory page on it.
pub(super) const INLINE_EXTENTS: usize = 4;
/// Where fields of a body start.
const LENGTH_AT: usize = 8;
const FIRST_DIRECTORY_AT: usize = 16;
const IDS_AT: usize = 24;
const ENTRIES_AT: usize = 4;
const NEXT_AT: usize = 8;

/// The `N` bytes of `bytes` at `at`, if there are that many.
pub(super) fn field<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?).and_then(|b| <[u8; N]>::try_from(b).ok())
}

/// The little-endian `u64` at `at`, if there is one.
pub(super) fn le_u64(bytes: &[u8], at: usize) -> Option<u64> {
    field(bytes, at).map(u64::from_le_bytes)
}

/// The bytes before page 0 of a file of pages of `size` bytes. They are
/// the header's three sectors, in as many whole pages as hold them.
pub(super) fn header_len(size: usize) -> usize {
    HEADER_BYTES.checked_next_multiple_of(size).unwrap_or(HEADER_BYTES)
}

/// The header of a new file of pages of `size` bytes, whose content
/// `pipeline` encodes, with an empty meta slot 0. It is `header_len(size)`
/// bytes long.
pub(super) fn header(hash: &dyn HashFunction, pipeline: &Pipeline, page_size: u32, size: usize) -> Vec<u8> {
    let mut h = header_fields(hash, &pipeline.ids(), (page_size, Features::NONE));
    h.resize(header_len(size), 0);
    let [first, _] = META_AT;
    let meta = encode_meta(hash, Meta { sequence: 0, pages: 0, trunk: NONE });
    if let Some(slot) = h.get_mut(first..first.saturating_add(meta.len())) {
        slot.copy_from_slice(&meta);
    }
    h
}

/// The header's fields before its meta slots, digest included. They name
/// the encodings `ids` and the key `hash` is keyed by, and declare
/// `features`. `formats.rs` writes them again once every page is in those,
/// with the features read.
pub(super) fn header_fields(hash: &dyn HashFunction, ids: &[EncodingId], (page_size, features): (u32, Features)) -> Vec<u8> {
    let mut h = Vec::with_capacity(DIGEST_AT.saturating_add(MAX_DIGEST_BYTES));
    h.extend_from_slice(&MAGIC);
    h.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    h.extend_from_slice(&[0; 2]);
    h.extend_from_slice(&hash.id().0.to_le_bytes());
    h.extend_from_slice(&page_size.to_le_bytes());
    h.extend_from_slice(&[0; 4]);
    h.extend_from_slice(&features.to_bytes());
    h.extend_from_slice(&encoding::ids_field_of(ids));
    h.extend_from_slice(&key_field(hash.key_name()));
    let digest = hash.hash(&h);
    h.extend_from_slice(digest.as_bytes());
    h
}

/// What a header records, after checking it.
pub(super) struct Header {
    /// The file's hash function, as given, so keyed by the key given.
    pub(super) hash: Arc<dyn HashFunction>,
    pub(super) page_size: u32,
    pub(super) encodings: Vec<EncodingId>,
    /// The name of the key the header names, empty of a function not
    /// keyed.
    pub(super) key: String,
    /// The features it declares, each required one known.
    pub(super) features: Features,
}

/// The header `bytes` hold, after checking it.
pub(super) fn read_header(bytes: &[u8], hashes: &[Arc<dyn HashFunction>], path: &Path) -> Result<Header> {
    let corrupt = |why: &str| SqlError::new(Code::Corrupt, format!("[DESIGN] {} is not a pager file: {why}", path.display()));
    if field::<8>(bytes, 0) != Some(MAGIC) {
        return Err(corrupt("its magic number is wrong"));
    }
    let version = field(bytes, VERSION_AT).map(u16::from_le_bytes);
    if version != Some(FORMAT_VERSION) {
        return Err(corrupt(&format!("its format version is {version:?}, and only {FORMAT_VERSION} is known")));
    }
    let id = HashId(field(bytes, HASH_AT).map(u32::from_le_bytes).unwrap_or_default());
    let hash = hashes.iter().find(|h| h.id() == id).ok_or_else(|| {
        SqlError::new(
            Code::Api,
            format!("[DESIGN] {} is checksummed with hash function {}, which is not given", path.display(), crate::hash::described(id)),
        )
    })?;
    let verified = read_key_field(bytes, KEY_AT).ok_or_else(|| corrupt("its key's name is malformed")).and_then(|name| {
        let verifier = verifier_of(hash, name)?;
        let stored = bytes.get(DIGEST_AT..DIGEST_AT.saturating_add(verifier.digest_len()));
        if stored != Some(verifier.hash(bytes.get(..DIGEST_AT).unwrap_or_default()).as_bytes()) {
            return Err(corrupt("its header fails its checksum"));
        }
        Ok(name)
    });
    // [DESIGN] RULES.md D1645. A header of the earlier layout is told so.
    let name = verified.map_err(|e| earlier::refused(bytes, (hash, EARLIER_KEY_AT), path).unwrap_or(e))?;
    // [DESIGN] RULES.md D1640. Checked once the digest holds.
    let features = Features::from_bytes(bytes.get(FEATURES_AT..).unwrap_or_default()).unwrap_or_default();
    features.check(PAGER_KNOWS, &format!("pager file {}", path.display()))?;
    let encodings = encoding::read_ids_field(bytes.get(ENCODINGS_AT..KEY_AT).unwrap_or_default())
        .ok_or_else(|| corrupt("its list of encodings is malformed"))?;
    let page_size = field(bytes, PAGE_SIZE_AT).map(u32::from_le_bytes).unwrap_or_default();
    Ok(Header { hash: Arc::clone(hash), page_size, encodings, key: name.to_owned(), features })
}

/// What a meta slot records, the state of the last `sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Meta {
    /// Counts the syncs; the slot with the higher one is current.
    pub(super) sequence: u64,
    /// Pages in the file.
    pub(super) pages: u64,
    /// The first trunk page of the free list, or `NONE`.
    pub(super) trunk: u64,
}

/// A meta slot's bytes.
pub(super) fn encode_meta(hash: &dyn HashFunction, meta: Meta) -> Vec<u8> {
    let mut m = Vec::with_capacity(META_FIELDS.saturating_add(hash.digest_len()));
    m.extend_from_slice(&meta.sequence.to_le_bytes());
    m.extend_from_slice(&meta.pages.to_le_bytes());
    m.extend_from_slice(&meta.trunk.to_le_bytes());
    m.extend_from_slice(&key_field(hash.key_name()));
    let digest = hash.hash(&m);
    m.extend_from_slice(digest.as_bytes());
    m
}

/// The meta slot at `at` of a header, if it is whole. It is verified
/// by the function keyed as the slot names, which `verifier` gives if it
/// can.
pub(super) fn decode_meta(verifier: &dyn Fn(&str) -> Option<Arc<dyn HashFunction>>, header: &[u8], at: usize) -> Option<Meta> {
    let fields = header.get(at..at.checked_add(META_FIELDS)?)?;
    let hash = verifier(read_key_field(fields, META_NUMBERS)?)?;
    let digest = header.get(at.checked_add(META_FIELDS)?..at.checked_add(META_FIELDS)?.checked_add(hash.digest_len())?)?;
    if hash.hash(fields).as_bytes() != digest {
        return None;
    }
    Some(Meta { sequence: le_u64(fields, META_SEQUENCE_AT)?, pages: le_u64(fields, META_PAGES_AT)?, trunk: le_u64(fields, META_TRUNK_AT)? })
}

/// The ids of the encodings the content of the data page `body` passed
/// through, if its field is whole.
pub(super) fn data_ids(body: &[u8]) -> Option<Vec<EncodingId>> {
    encoding::read_ids_field(body.get(IDS_AT..IDS_AT.checked_add(encoding::ENCODINGS_FIELD)?)?)
}

/// The body of a data page holding `inline` of `length` content bytes,
/// encoded through the pipeline `ids` name, the rest in overflow pages
/// listed by `extents` (at most `INLINE_EXTENTS`) and then by the directory
/// at `directory`.
///
/// # Errors
///
/// SQLCODE -910 if `extents` are more than a count field holds.
pub(super) fn data_body(length: u64, (extents, directory): (&[Extent], u64), ids: &[EncodingId], inline: &[u8]) -> Result<Vec<u8>> {
    let mut b = Vec::with_capacity(DATA_HEADER.saturating_add(extents.len().saturating_mul(ENTRY)).saturating_add(inline.len()));
    b.push(KIND_DATA);
    b.extend_from_slice(&[0; 3]);
    b.extend_from_slice(&count_field(extents.len())?);
    b.extend_from_slice(&length.to_le_bytes());
    b.extend_from_slice(&directory.to_le_bytes());
    b.extend_from_slice(&encoding::ids_field_of(ids));
    push_entries(&mut b, extents);
    b.extend_from_slice(inline);
    Ok(b)
}

/// What a data page's body says of its content.
pub(super) struct DataHeader {
    /// Its content's bytes.
    pub(super) length: u64,
    /// Its overflow extents it lists itself.
    pub(super) extents: Vec<Extent>,
    /// Its first directory page, or `NONE`.
    pub(super) directory: u64,
    /// Where its inline content starts in the body.
    pub(super) start: usize,
    /// The ids of the pipeline its content passed through.
    pub(super) ids: Vec<EncodingId>,
}

/// Appends `entries` to `b`.
fn push_entries(b: &mut Vec<u8>, entries: &[Extent]) {
    for e in entries {
        b.extend_from_slice(&e.start.0.to_le_bytes());
        b.extend_from_slice(&e.count.to_le_bytes());
    }
}

/// What a data page's body says of its content, if it is well formed.
pub(super) fn data_header(body: &[u8]) -> Option<DataHeader> {
    let count = usize::try_from(field(body, ENTRIES_AT).map(u32::from_le_bytes)?).ok().filter(|&n| n <= INLINE_EXTENTS)?;
    let length = le_u64(body, LENGTH_AT)?;
    let directory = le_u64(body, FIRST_DIRECTORY_AT)?;
    let ids = encoding::read_ids_field(body.get(IDS_AT..DATA_HEADER)?)?;
    let extents = entries_at(body, DATA_HEADER, count)?;
    Some(DataHeader { length, extents, directory, start: DATA_HEADER.checked_add(count.checked_mul(ENTRY)?)?, ids })
}

/// Where within a body of `len` bytes the content `header` describes lies,
/// if the body holds all of it and lists no overflow page, as most pages
/// do (RULES.md D3841).
pub(super) fn inline_whole(header: &DataHeader, len: usize) -> Option<std::ops::Range<usize>> {
    let end = header.start.checked_add(usize::try_from(header.length).ok()?)?;
    (header.extents.is_empty() && end <= len).then_some(header.start..end)
}

/// `count` entries of `body` from `at`.
fn entries_at(body: &[u8], at: usize, count: usize) -> Option<Vec<Extent>> {
    let mut entries = Vec::with_capacity(count.min(body.len()));
    for n in 0..count {
        let e = at.checked_add(n.checked_mul(ENTRY)?)?;
        entries.push(Extent { start: PageId(le_u64(body, e)?), count: le_u64(body, e.checked_add(PAGE_NUMBER_BYTES)?)? });
    }
    Some(entries)
}

/// The body of an overflow page holding `content`.
pub(super) fn overflow_body(content: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(OVERFLOW_HEADER.saturating_add(content.len()));
    b.push(KIND_OVERFLOW);
    b.extend_from_slice(&[0; 7]);
    b.extend_from_slice(content);
    b
}

/// The body of a directory or trunk page (`kind`) listing `entries`, then
/// continued at `next`.
///
/// # Errors
///
/// SQLCODE -910 if `entries` are more than a count field holds.
pub(super) fn list_body(kind: u8, entries: &[Extent], next: u64) -> Result<Vec<u8>> {
    let mut b = Vec::with_capacity(LIST_HEADER.saturating_add(entries.len().saturating_mul(ENTRY)));
    b.push(kind);
    b.extend_from_slice(&[0; 3]);
    b.extend_from_slice(&count_field(entries.len())?);
    b.extend_from_slice(&next.to_le_bytes());
    push_entries(&mut b, entries);
    Ok(b)
}

/// `count` as a page's little-endian u32 count field. A page holds far
/// fewer entries than that, so a count past it is a fault of the caller.
///
/// # Errors
///
/// SQLCODE -910 if `count` is past u32's range.
fn count_field(count: usize) -> Result<[u8; 4]> {
    let field = u32::try_from(count)
        .map_err(|_| SqlError::new(Code::Api, format!("[DESIGN] a page cannot count {count} entries (RULES.md D30)")))?;
    Ok(field.to_le_bytes())
}

/// The entries of a directory or trunk body, and the page it continues at.
pub(super) fn list_entries(body: &[u8]) -> Option<(Vec<Extent>, u64)> {
    let count = usize::try_from(field(body, ENTRIES_AT).map(u32::from_le_bytes)?).ok()?;
    Some((entries_at(body, LIST_HEADER, count)?, le_u64(body, NEXT_AT)?))
}

// Unit tests of where the header's fields, the meta slots and page 0 lie
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::pager::{MAX_PAGE_SIZE, MIN_PAGE_SIZE};

    /// The first and last sector of the `len` bytes at `from`.
    fn sectors(from: usize, len: usize) -> (usize, usize) {
        let last = from.checked_add(len).and_then(|end| end.checked_sub(1)).unwrap();
        (from.div_euclid(SECTOR), last.div_euclid(SECTOR))
    }

    /// Verifies: [DESIGN] RULES.md D26, D30. The header's fields and each
    /// meta slot, each digest of `MAX_DIGEST_BYTES` (SHA-512's 64 bytes)
    /// included, lie each within a sector of its own, all within the
    /// header.
    ///
    /// Regression test (R-TEST-7). The slots once sat at 1024 and 2048, in
    /// one 4 KiB sector with the header's fields, so one torn write could
    /// damage both.
    #[test]
    fn the_header_and_each_meta_slot_have_a_sector_of_their_own() {
        let fields = sectors(0, DIGEST_AT.checked_add(MAX_DIGEST_BYTES).unwrap());
        let [first, second] = META_AT.map(|at| sectors(at, META_FIELDS.checked_add(MAX_DIGEST_BYTES).unwrap()));
        assert_eq!([fields.0, first.0, second.0], [fields.1, first.1, second.1], "each within one sector");
        assert!(fields.1 < first.0 && first.1 < second.0, "{fields:?} {first:?} {second:?}");
        assert_eq!(sectors(0, HEADER_BYTES).1, second.1, "within the header");
    }

    /// Verifies: [DESIGN] RULES.md D30. Page 0 starts at the first whole
    /// page past the header's three sectors, for every page size.
    #[test]
    fn page_zero_starts_at_the_first_whole_page_past_the_header() {
        let sizes = (MIN_PAGE_SIZE.trailing_zeros()..=MAX_PAGE_SIZE.trailing_zeros()).map(|shift| 1_usize.checked_shl(shift).unwrap());
        for size in sizes {
            let at = header_len(size);
            assert!(at >= HEADER_BYTES && at.is_multiple_of(size), "{size}: {at}");
            assert!(at.checked_sub(size).unwrap() < HEADER_BYTES, "{size}: {at}, a page too far");
        }
        assert_eq!([header_len(4096), header_len(8192), header_len(65_536)], [12_288, 16_384, 65_536]);
    }

    /// Verifies: [DESIGN] RULES.md D1640. A pager file whose header, its
    /// digest holding, requires a feature bit this release does not know
    /// is refused with SQLCODE -916, naming the file and the bit. One
    /// declaring the bit optional opens, its features as written.
    #[test]
    fn a_pager_file_of_an_unknown_required_feature_is_refused() {
        use crate::hash::crc::{CRC32_ISCSI, Crc};
        let crc: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let path = Path::new("later.pages");
        let later = header_fields(&*crc, &[], (4096, Features { requires: 1 << 12, optional: 0 }));
        let refused = read_header(&later, std::slice::from_ref(&crc), path).err().unwrap();
        assert_eq!(refused.code, Code::Corrupt);
        assert!(refused.msg.contains("later.pages") && refused.msg.contains("bit 12"), "{}", refused.msg);
        let optional = Features { requires: 0, optional: 1 << 12 };
        let read = read_header(&header_fields(&*crc, &[], (4096, optional)), &[crc], path).unwrap();
        assert_eq!((read.features, read.page_size), (optional, 4096));
    }

    /// Verifies: [DESIGN] RULES.md D1645. A pager file's header as it was
    /// written before the formats were settled, its encodings straight
    /// after its page size and its digest whole there, is refused with
    /// SQLCODE -916 naming the file and saying it was made before the
    /// formats were settled, not that it is damaged.
    #[test]
    fn a_header_of_the_earlier_layout_is_refused_as_made_before() {
        use crate::hash::crc::{CRC32_ISCSI, Crc};
        let crc: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let mut earlier = Vec::new();
        earlier.extend_from_slice(&MAGIC);
        earlier.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        earlier.extend_from_slice(&[0; 2]);
        earlier.extend_from_slice(&crc.id().0.to_le_bytes());
        earlier.extend_from_slice(&4096_u32.to_le_bytes());
        earlier.extend_from_slice(&[0; 4]);
        earlier.extend_from_slice(&encoding::ids_field_of(&[]));
        earlier.extend_from_slice(&key_field(None));
        let digest = crc.hash(&earlier);
        earlier.extend_from_slice(digest.as_bytes());
        earlier.resize(SECTOR, 0);
        let refused = read_header(&earlier, &[crc], Path::new("data")).err().unwrap();
        assert_eq!(refused.code, Code::Corrupt);
        assert!(refused.msg.contains("data") && refused.msg.contains("made before the version-1 formats"), "{}", refused.msg);
    }
}
