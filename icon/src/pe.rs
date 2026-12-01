//! The icon a Windows program carries, read back from the program's file
//! (RULES.md D1602), so a build can be checked to hold the icon it was
//! given. The file is read as the PE format's specification lays it out.
//!
//! ```text
//! MS-DOS header     "MZ" ... the PE header's offset (32) at 0x3C
//! PE header         "PE\0\0" | the file header (20) | the optional header
//! optional header   its magic, PE32 or PE32+ ... the data directories'
//!                   count (32) | (address (32) | length (32))...,
//!                   the third the resource table
//! section headers   40 bytes each, after the optional header
//! ```
//!
//! The icon Windows shows for a program is its first group icon, so that
//! is the one read, and each image it names is read from the icons by its
//! id. Every resource is read in its first language.

use crate::bytes::{self, Reader, span};
use crate::error::{Error, Result};
use crate::ico::Icon;
use crate::tree::{DIRECTORY, ENTRY, SUBDIRECTORY};

/// The MS-DOS header's signature.
const MZ: [u8; 2] = *b"MZ";
/// Where the MS-DOS header holds the PE header's offset.
const PE_OFFSET: usize = 0x3C;
/// The PE header's signature.
const PE: [u8; 4] = *b"PE\0\0";
/// The file header's bytes before its count of sections.
const BEFORE_SECTIONS: usize = 2;
/// The file header's bytes between its count of sections and the
/// optional header's length.
const BEFORE_OPTIONAL: usize = 12;
/// The file header's bytes after the optional header's length.
const AFTER_OPTIONAL: usize = 2;
/// The optional header's magic of a 32-bit image, and its bytes before
/// the count of data directories.
const PE32: u16 = 0x010B;
const PE32_FIELDS: usize = 92;
/// The optional header's magic of a 64-bit image, and its bytes before
/// the count of data directories.
const PE32_PLUS: u16 = 0x020B;
const PE32_PLUS_FIELDS: usize = 108;
/// The resource table's place among the data directories, counted from 0.
const RESOURCE_TABLE: u32 = 2;
/// Bytes of a data directory.
const DATA_DIRECTORY: usize = 8;
/// Bytes of a section header, and of its name and virtual size before the
/// fields read.
const SECTION_HEADER: usize = 40;
const BEFORE_ADDRESS: usize = 12;
/// A resource directory's bytes before its two counts of entries.
const BEFORE_COUNTS: usize = 12;
/// Bytes of a data entry's address and length, the fields read of it.
const DATA_FIELDS: usize = 8;
/// The bit of a directory's entry that marks it named, not numbered.
const NAMED: u32 = 0x8000_0000;
/// The resource types of an icon's images and of a group icon.
pub(crate) const RT_ICON: u16 = 3;
pub(crate) const RT_GROUP_ICON: u16 = 14;

/// The icon a program's file shows in Windows.
///
/// # Errors
///
/// When `program` is not a Windows program, holds no resources or no
/// group icon, or a part of its tree points outside the file.
pub fn program_icon(program: &[u8]) -> Result<Icon> {
    let resources = Resources::of(program)?;
    let groups = resources.directory(0, Pick::Id(RT_GROUP_ICON))?;
    let group = resources.leaf(resources.directory(groups, Pick::First)?)?;
    let icons = resources.directory(0, Pick::Id(RT_ICON))?;
    Icon::from_group(group, |id| {
        let languages = resources.directory(icons, Pick::Id(id))?;
        resources.leaf(languages).map(<[u8]>::to_vec)
    })
}

/// Which entry of a directory to follow.
#[derive(Clone, Copy)]
enum Pick {
    /// The first, named or numbered.
    First,
    /// The one numbered so.
    Id(u16),
}

/// A section of the program, where its addresses lie in the file.
struct Mapped {
    /// Its address relative to the image.
    address: usize,
    /// Its length in the file.
    length: usize,
    /// Where it starts in the file.
    start: usize,
}

/// A program's resource tree.
struct Resources<'a> {
    file: &'a [u8],
    sections: Vec<Mapped>,
    /// The resource table's address relative to the image.
    root: usize,
}

impl<'a> Resources<'a> {
    /// The resource tree of `file`.
    fn of(file: &'a [u8]) -> Result<Resources<'a>> {
        if !file.starts_with(&MZ) {
            return Err(Error::new("not a Windows program: it has no MS-DOS header"));
        }
        let mut reader = Reader::new(file, Reader::new(file, PE_OFFSET).offset()?);
        if reader.take(PE.len())? != PE {
            return Err(Error::new("not a Windows program: it has no PE header"));
        }
        reader.take(BEFORE_SECTIONS)?;
        let count = reader.u16()?;
        reader.take(BEFORE_OPTIONAL)?;
        let optional = usize::from(reader.u16()?);
        reader.take(AFTER_OPTIONAL)?;
        let root = resource_table(reader.take(optional)?)?;
        let mut sections = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let mut fields = Reader::new(reader.take(SECTION_HEADER)?, BEFORE_ADDRESS);
            let address = fields.offset()?;
            let length = fields.offset()?;
            let start = fields.offset()?;
            sections.push(Mapped { address, length, start });
        }
        Ok(Resources { file, sections, root })
    }

    /// The `length` bytes at `address`, relative to the image.
    fn at(&self, address: usize, length: usize) -> Result<&'a [u8]> {
        let within = |s: &&Mapped| address >= s.address && address.saturating_sub(s.address) < s.length;
        let Some(section) = self.sections.iter().find(within) else {
            return Err(Error::new(format!("the address {address:#x} is in no section of the file")));
        };
        let offset = address.saturating_sub(section.address);
        if bytes::add(offset, length)? > section.length {
            return Err(Error::new(format!("{length} bytes at {address:#x} run past their section")));
        }
        span(self.file, bytes::add(section.start, offset)?, length)
    }

    /// The offset of the directory that the entry `pick` of the directory
    /// at `offset` leads to.
    fn directory(&self, offset: usize, pick: Pick) -> Result<usize> {
        let target = self.entry(offset, pick)?;
        if target & SUBDIRECTORY == 0 {
            return Err(Error::new("a resource's tree ends before its language"));
        }
        bytes::widen(target & !SUBDIRECTORY)
    }

    /// The bytes of the first language of the resource whose directory of
    /// languages is at `offset`.
    fn leaf(&self, offset: usize) -> Result<&'a [u8]> {
        let target = self.entry(offset, Pick::First)?;
        if target & SUBDIRECTORY != 0 {
            return Err(Error::new("a resource's tree goes on past its language"));
        }
        let entry = bytes::add(self.root, bytes::widen(target)?)?;
        let mut fields = Reader::new(self.at(entry, DATA_FIELDS)?, 0);
        let address = fields.offset()?;
        let length = fields.offset()?;
        self.at(address, length)
    }

    /// The target of the entry `pick` of the directory at `offset`.
    fn entry(&self, offset: usize, pick: Pick) -> Result<u32> {
        let address = bytes::add(self.root, offset)?;
        let mut header = Reader::new(self.at(address, DIRECTORY)?, BEFORE_COUNTS);
        let count = bytes::add(usize::from(header.u16()?), usize::from(header.u16()?))?;
        let mut entries = Reader::new(self.at(bytes::add(address, DIRECTORY)?, bytes::mul(count, ENTRY)?)?, 0);
        for _ in 0..count {
            let name = entries.u32()?;
            let target = entries.u32()?;
            if pick.takes(name) {
                return Ok(target);
            }
        }
        Err(Error::new(match pick {
            Pick::First => String::from("a resource directory is empty"),
            Pick::Id(id) => format!("the program holds no resource numbered {id} where one is looked for"),
        }))
    }
}

impl Pick {
    /// Whether it takes the entry of `name`.
    fn takes(self, name: u32) -> bool {
        match self {
            Pick::First => true,
            Pick::Id(id) => name & NAMED == 0 && name == u32::from(id),
        }
    }
}

/// The resource table's address, from the optional header `optional`.
fn resource_table(optional: &[u8]) -> Result<usize> {
    let fields = match Reader::new(optional, 0).u16()? {
        PE32 => PE32_FIELDS,
        PE32_PLUS => PE32_PLUS_FIELDS,
        other => return Err(Error::new(format!("the optional header's magic {other:#x} is neither PE32's nor PE32+'s"))),
    };
    let mut directories = Reader::new(optional, fields);
    if directories.u32()? <= RESOURCE_TABLE {
        return Err(Error::new("the program has no resource table"));
    }
    directories.take(bytes::mul(bytes::widen(RESOURCE_TABLE)?, DATA_DIRECTORY)?)?;
    let address = directories.offset()?;
    if address == 0 {
        return Err(Error::new("the program holds no resources"));
    }
    Ok(address)
}

#[cfg(test)]
pub(crate) mod tests;
