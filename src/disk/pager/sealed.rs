//! \[DESIGN\] A pager file's pages as bytes on the file (RULES.md D30).
//! Each is sealed with its trailer. That holds its version as it was
//! written (`version.rs`, RULES.md D1642), its number, the name of the key
//! its checksum is made with if the file's hash function is keyed, and the
//! digest of all before it. A page is unsealed by the function keyed as its
//! trailer names (`named.rs`), so a page keeps its key while the file's
//! changes. A data page is read here into the buffer it is wanted in, and
//! checked and loaded there (RULES.md D3841).

use std::sync::atomic::Ordering;

use super::format::{self, TRAILER_NUMBERS, VERSION_BYTES};
use super::version::PageVersion;
use super::{PageId, Pager, add};
use crate::error::{Code, Result, SqlError};
use crate::hash::{KEY_FIELD, key_field, read_key_field};

impl Pager {
    /// Bytes of a page's body, the page less its trailer.
    pub(super) fn body_size(&self) -> usize {
        self.page_size.saturating_sub(self.hash.trailer_len())
    }

    /// The byte offset of page `id`, past the header.
    pub(super) fn offset(&self, id: u64) -> Result<u64> {
        let page = u64::try_from(self.page_size).unwrap_or(u64::MAX);
        let header = u64::try_from(format::header_len(self.page_size)).unwrap_or(u64::MAX);
        id.checked_mul(page)
            .and_then(|at| at.checked_add(header))
            .ok_or_else(|| SqlError::new(Code::Io, format!("[DESIGN] page {id} of {} would be beyond 2^64 bytes", self.path.display())))
    }

    /// Appends page `id` holding `body`, padded, with its trailer, to `out`.
    /// Its version is the one a page written now takes (`version_now`).
    pub(super) fn seal(&self, id: u64, body: &[u8], out: &mut Vec<u8>) {
        let hash = self.hash.current();
        let start = out.len();
        out.extend_from_slice(body);
        out.resize(start.saturating_add(self.body_size()), 0);
        out.extend_from_slice(&self.version_now().0.to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
        if hash.keyed() {
            out.extend_from_slice(&key_field(hash.key_name()));
        }
        let digest = hash.hash(out.get(start..).unwrap_or_default());
        out.extend_from_slice(digest.as_bytes());
    }

    /// The body of page `id` within its bytes `page`, or `None` if it was
    /// never written.
    pub(super) fn unseal<'a>(&self, id: u64, page: &'a [u8]) -> Result<Option<&'a [u8]>> {
        Ok(self.unsealed(id, page)?.map(|(body, _)| body))
    }

    /// As `unseal`, with the page's version, which its digest covers.
    pub(super) fn unsealed<'a>(&self, id: u64, page: &'a [u8]) -> Result<Option<(&'a [u8], PageVersion)>> {
        if page.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        let body_size = self.body_size();
        let (body, trailer) = page.split_at(body_size.min(page.len()));
        let version = PageVersion(format::le_u64(trailer, 0).unwrap_or_default());
        let stored = format::le_u64(trailer, VERSION_BYTES);
        let keyed = self.hash.current().keyed();
        let name = if keyed { read_key_field(trailer, TRAILER_NUMBERS) } else { Some("") };
        let digest_at = TRAILER_NUMBERS.saturating_add(if keyed { KEY_FIELD } else { 0 });
        let digest = trailer.get(digest_at..).unwrap_or_default();
        let signed = page.get(..body_size.saturating_add(digest_at)).unwrap_or_default();
        let verified = match name.map(|name| self.hash.verifier(name)) {
            Some(Ok(hash)) => hash.hash(signed).as_bytes() == digest,
            Some(Err(e)) => return Err(e),
            None => false,
        };
        if stored == Some(id) && verified {
            return Ok(Some((body, version)));
        }
        add(&self.counters.corrupt_reads, 1);
        let why = match stored.filter(|&other| other != id) {
            Some(other) => format!("it holds page {other}, written in the wrong place"),
            None => "it fails its checksum: torn or corrupted".to_owned(),
        };
        Err(SqlError::new(Code::Corrupt, format!("[DESIGN] page {id} of {}: {why}", self.path.display())))
    }

    /// The body of page `id`, or `None` if it was never written.
    pub(super) fn read_body(&self, id: u64) -> Result<Option<Vec<u8>>> {
        self.read_body_at(id, PageVersion::NONE)
    }

    /// The body of page `id`, or `None` if it was never written, refused if
    /// its version is before `floor` (`version.rs`).
    pub(super) fn read_body_at(&self, id: u64, floor: PageVersion) -> Result<Option<Vec<u8>>> {
        if id >= self.on_file.load(Ordering::Acquire) {
            return Ok(None);
        }
        let mut page = self.read_run(id, 1)?;
        // [DESIGN] RULES.md D474. The body is the page's front, so the page
        // read is cut to it, not copied.
        let Some((body, version)) = self.unsealed(id, &page)?.map(|(b, v)| (b.len(), v)) else { return Ok(None) };
        self.check_version(id, version, floor)?;
        page.truncate(body);
        Ok(Some(page))
    }

    /// Reads the body of page `id` into `body`, in place of what it held,
    /// and says whether the page was ever written, `body` left empty if
    /// not. It is refused if its version is before `floor` (`version.rs`).
    /// The page is read over the bytes `body` holds, reusing its buffer,
    /// and cut to its body after its checksum is checked (RULES.md D474,
    /// D3841).
    pub(super) fn read_body_into(&self, id: u64, floor: PageVersion, body: &mut Vec<u8>) -> Result<bool> {
        if id >= self.on_file.load(Ordering::Acquire) {
            body.clear();
            return Ok(false);
        }
        // Only the bytes past what it held are zeroed before the read
        // overwrites them all.
        body.resize(self.page_size, 0);
        self.file.read_exact_at(body.as_mut_slice(), self.offset(id)?)?;
        let Some((len, version)) = self.unsealed(id, body)?.map(|(b, v)| (b.len(), v)) else {
            body.clear();
            return Ok(false);
        };
        self.check_version(id, version, floor)?;
        body.truncate(len);
        Ok(true)
    }

    /// The bytes of `count` pages from `start`, in one read.
    pub(super) fn read_run(&self, start: u64, count: u64) -> Result<Vec<u8>> {
        let len =
            usize::try_from(count).ok().and_then(|n| n.checked_mul(self.page_size)).ok_or_else(|| self.damaged("an extent is too long"))?;
        let mut bytes = vec![0; len];
        self.file.read_exact_at(&mut bytes, self.offset(start)?)?;
        Ok(bytes)
    }

    /// Writes `sealed`, whole pages from `start`, in one write.
    pub(super) fn write_run(&self, start: u64, sealed: &[u8]) -> Result<()> {
        self.file.write_all_at(sealed, self.offset(start)?)?;
        let pages = u64::try_from(sealed.len().checked_div(self.page_size).unwrap_or_default()).unwrap_or(u64::MAX);
        self.on_file.fetch_max(start.saturating_add(pages), Ordering::AcqRel);
        Ok(())
    }
}

impl Pager {
    /// `read`'s work, the page refused if its version is before `floor`
    /// (`version.rs`).
    ///
    /// \[DESIGN\] RULES.md D3841. The page is read into `content`'s own
    /// buffer, the frame's that a pool reuses, and checked there. A plain
    /// page whose content it holds whole has its content moved to the
    /// buffer's front, so a miss allocates nothing and copies the page once
    /// from the file. Any other page is loaded from that buffer as before.
    pub(super) fn read_from(&self, id: PageId, floor: PageVersion, content: &mut Vec<u8>) -> Result<()> {
        self.check_in_use(id)?;
        add(&self.counters.reads, 1);
        if !self.read_body_into(id.0, floor, content)? {
            add(&self.counters.new_reads, 1);
            self.known.set(id.0, &[]);
            return Ok(());
        }
        self.check_data(id, content)?;
        let header = format::data_header(content).ok_or_else(|| self.damaged("a data page is malformed"))?;
        // With no directory its overflow is known without reading anything
        // else. It is none, or only what the page lists itself.
        if header.directory == format::NONE {
            self.known.set(id.0, &header.extents);
        }
        let plain = self.pipeline.plain(&header.ids);
        if plain && let Some(inline) = format::inline_whole(&header, content.len()) {
            let len = inline.len();
            content.copy_within(inline, 0);
            content.truncate(len);
            return Ok(());
        }
        let mut body = std::mem::take(content);
        if plain {
            return self.load(&body, content);
        }
        let mut stored = Vec::new();
        self.load(&body, &mut stored)?;
        let decoded = self.pipeline.decode(id.0, &header.ids, &stored)?;
        // The buffer the page was read into holds the decoded content.
        body.clear();
        body.extend_from_slice(&decoded);
        *content = body;
        Ok(())
    }
}
