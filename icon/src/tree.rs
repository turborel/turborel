//! A resource section's tree (RULES.md D1601), as the PE format's chapter
//! on the `.rsrc` section lays it out. A directory of types leads to a
//! directory of resources for each type, and each resource to a directory
//! of its languages, here one. Each language's leaf is a data entry, which
//! gives the address and length of the resource's bytes.
//!
//! ```text
//! directory:   characteristics (32) | time (32) | version (16, 16)
//!              | named entries (16) | numbered entries (16) | entry...
//! entry:       number (32) | offset (32), its top bit set for a directory
//! data entry:  address (32) | length (32) | code page (32) | reserved (32)
//! ```
//!
//! The directories come first, the types', the resources' and the
//! languages', then the data entries, then the bytes, as a resource
//! compiler lays them out. Offsets between directories count from the
//! section's start. A data entry's address is relative to the program's
//! image, which only the linker knows, so the section holds each one's
//! offset in the section, and the object file relocates it.

use crate::bytes::{self, put16, put32};
use crate::error::{Error, Result};

/// Bytes of a directory's header.
pub(crate) const DIRECTORY: usize = 16;
/// Bytes of a directory's entry.
pub(crate) const ENTRY: usize = 8;
/// Bytes of a data entry.
const DATA_ENTRY: usize = 16;
/// The bit of an entry's offset that marks a directory, not a data entry.
pub(crate) const SUBDIRECTORY: u32 = 0x8000_0000;
/// Each resource's bytes start at a multiple of 8, as a resource compiler
/// places them, which aligns every field a resource holds.
const DATA_ALIGNMENT: usize = 8;
/// The one language of each resource, LANG_NEUTRAL with SUBLANG_NEUTRAL,
/// which a lookup in any language finds.
pub(crate) const NEUTRAL: u32 = 0;

/// A type of resource and its resources, each by number, in ascending
/// order of both.
pub(crate) struct Kind<'a> {
    /// The type's number, as RT_ICON.
    pub id: u16,
    /// Each resource's number and bytes.
    pub resources: Vec<(u16, &'a [u8])>,
}

/// A resource section, and where its data entries hold offsets that the
/// linker must make addresses.
pub(crate) struct Section {
    /// The section's bytes.
    pub bytes: Vec<u8>,
    /// The offset of each data entry's address field.
    pub fixups: Vec<usize>,
}

/// Where each part of the section goes.
struct Layout {
    /// Each type's directory.
    kinds: Vec<usize>,
    /// Each resource's directory of languages, in the order of the types.
    languages: Vec<usize>,
    /// Each resource's data entry.
    entries: Vec<usize>,
    /// Each resource's bytes.
    data: Vec<usize>,
    /// The section's length.
    end: usize,
}

impl Layout {
    /// The layout of `kinds`, whose resources are `leaves` in order.
    fn of(kinds: &[Kind<'_>], leaves: &[(u16, &[u8])]) -> Result<Layout> {
        let mut at = directory(kinds.len())?;
        let mut layout = Layout { kinds: Vec::new(), languages: Vec::new(), entries: Vec::new(), data: Vec::new(), end: 0 };
        for kind in kinds {
            layout.kinds.push(at);
            at = bytes::add(at, directory(kind.resources.len())?)?;
        }
        for _ in leaves {
            layout.languages.push(at);
            at = bytes::add(at, directory(1)?)?;
        }
        for _ in leaves {
            layout.entries.push(at);
            at = bytes::add(at, DATA_ENTRY)?;
        }
        for (_, data) in leaves {
            at = bytes::align(at, DATA_ALIGNMENT)?;
            layout.data.push(at);
            at = bytes::add(at, data.len())?;
        }
        // An offset's top bit marks a directory, so the section stays below it.
        if bytes::narrow(at).is_ok_and(|end| end < SUBDIRECTORY) {
            layout.end = at;
            Ok(layout)
        } else {
            Err(Error::new(format!("a resource section of {at} bytes is too long")))
        }
    }
}

/// The resource section of `kinds`.
pub(crate) fn section(kinds: &[Kind<'_>]) -> Result<Section> {
    let leaves: Vec<(u16, &[u8])> = kinds.iter().flat_map(|k| k.resources.iter().copied()).collect();
    let layout = Layout::of(kinds, &leaves)?;
    let mut out = Vec::with_capacity(layout.end);
    let types: Vec<(u32, usize)> = kinds.iter().map(|k| u32::from(k.id)).zip(layout.kinds.iter().copied()).collect();
    write_directory(&mut out, &types, SUBDIRECTORY)?;
    let mut languages = layout.languages.iter().copied();
    for kind in kinds {
        let names: Vec<(u32, usize)> = kind.resources.iter().map(|(id, _)| u32::from(*id)).zip(languages.by_ref()).collect();
        write_directory(&mut out, &names, SUBDIRECTORY)?;
    }
    for entry in &layout.entries {
        write_directory(&mut out, &[(NEUTRAL, *entry)], 0)?;
    }
    let mut fixups = Vec::with_capacity(leaves.len());
    for ((_, data), at) in leaves.iter().zip(&layout.data) {
        fixups.push(out.len());
        put32(&mut out, bytes::narrow(*at)?);
        put32(&mut out, bytes::narrow(data.len())?);
        put32(&mut out, 0);
        put32(&mut out, 0);
    }
    for (_, data) in &leaves {
        bytes::pad(&mut out, DATA_ALIGNMENT)?;
        out.extend_from_slice(data);
    }
    Ok(Section { bytes: out, fixups })
}

/// The bytes of a directory of `entries` entries.
fn directory(entries: usize) -> Result<usize> {
    bytes::add(DIRECTORY, bytes::mul(entries, ENTRY)?)
}

/// Writes a directory of numbered `entries`, each a number and the offset
/// it leads to, `flag` marking the offsets as directories or not.
fn write_directory(out: &mut Vec<u8>, entries: &[(u32, usize)], flag: u32) -> Result<()> {
    put32(out, 0);
    put32(out, 0);
    put16(out, 0);
    put16(out, 0);
    put16(out, 0);
    put16(out, bytes::narrow16(entries.len())?);
    for (id, at) in entries {
        put32(out, *id);
        put32(out, bytes::narrow(*at)? | flag);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes::Reader;

    /// Verifies: [DESIGN] D1601 the section holds the directory of types,
    /// each type's directory of resources and each resource's directory of
    /// one neutral language, then the data entries and the bytes, each
    /// resource's bytes at a multiple of 8 and its entry's address the
    /// offset of its bytes, which a fixup marks.
    #[test]
    fn the_tree_leads_from_each_type_to_each_resource() {
        let kinds = [Kind { id: 3, resources: vec![(1, &b"abc"[..]), (2, b"defgh")] }, Kind { id: 14, resources: vec![(1, b"z")] }];
        let section = section(&kinds).unwrap();
        let bytes = &section.bytes;
        // The root: no named entries, 2 numbered, each leading to a directory.
        let mut root = Reader::new(bytes, 12);
        assert_eq!((root.u16().unwrap(), root.u16().unwrap()), (0, 2));
        assert_eq!((root.u32().unwrap(), root.u32().unwrap()), (3, SUBDIRECTORY | 0x20));
        assert_eq!((root.u32().unwrap(), root.u32().unwrap()), (14, SUBDIRECTORY | 0x40));
        let mut icons = Reader::new(bytes, 32 + 14);
        assert_eq!(icons.u16().unwrap(), 2);
        assert_eq!((icons.u32().unwrap(), icons.u32().unwrap()), (1, SUBDIRECTORY | 0x58));
        assert_eq!((icons.u32().unwrap(), icons.u32().unwrap()), (2, SUBDIRECTORY | 0x70));
        let mut language = Reader::new(bytes, 88 + 14);
        assert_eq!(language.u16().unwrap(), 1);
        assert_eq!((language.u32().unwrap(), language.u32().unwrap()), (NEUTRAL, 160));
        assert_eq!(section.fixups, [160, 176, 192]);
        for (fixup, data) in section.fixups.iter().zip([&b"abc"[..], b"defgh", b"z"]) {
            let mut entry = Reader::new(bytes, *fixup);
            let at = entry.offset().unwrap();
            assert_eq!(at.checked_rem(8), Some(0));
            assert_eq!(entry.offset().unwrap(), data.len());
            assert_eq!(&bytes[at..][..data.len()], data);
        }
        assert_eq!(bytes.len(), 225);
    }

    /// Verifies: [DESIGN] D1601 a type with more resources than a
    /// directory can count is refused.
    #[test]
    fn a_directory_counts_at_most_its_field() {
        let many = vec![(1, &b""[..]); 65_536];
        assert!(section(&[Kind { id: 3, resources: many }]).is_err());
    }
}
