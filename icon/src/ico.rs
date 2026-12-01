//! Icon files, and the group icon a program holds for one (RULES.md
//! D1601). Both are laid out as Microsoft's documentation of icons
//! describes them.
//!
//! ```text
//! icon file:   reserved 0 (16) | type 1 (16) | count (16) | entry...  | images
//! entry:       width (8) | height (8) | colors (8) | reserved (8)
//!              | planes (16) | bits per pixel (16) | bytes (32) | offset (32)
//! group icon:  reserved 0 (16) | type 1 (16) | count (16) | member...
//! member:      the entry's first six fields | bytes (32) | the image's id (16)
//! ```
//!
//! A width or height of 0 is 256 pixels. Each image is a PNG stream or a
//! device-independent bitmap, which starts with its header's size.

use crate::bytes::{self, Reader, U32, put16, put32};
use crate::error::{Error, Result};

/// The type both headers give an icon. 2 is a cursor's.
const ICON_TYPE: u16 = 1;
/// The signature every PNG stream begins with (PNG, ISO/IEC 15948 §5.2).
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// The size BITMAPINFOHEADER gives itself first, in bytes, which begins a
/// bitmap image.
const BITMAP_HEADER: u32 = 40;
/// The pixels a width or height of 0 stands for.
const FULL_SIZE: u16 = 256;

/// One image of an icon, as an icon file's entry and a group icon's
/// member both describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Its width in pixels, 0 for 256.
    pub width: u8,
    /// Its height in pixels, 0 for 256.
    pub height: u8,
    /// The colors of its palette, 0 for none.
    pub colors: u8,
    /// Its color planes.
    pub planes: u16,
    /// Its bits per pixel.
    pub bit_count: u16,
    /// Its bytes, a PNG stream or a bitmap.
    pub data: Vec<u8>,
}

impl Image {
    /// Its width in pixels, the entry's 0 read as 256.
    pub fn pixels(&self) -> u16 {
        if self.width == 0 { FULL_SIZE } else { u16::from(self.width) }
    }
}

/// An icon, the same picture at several sizes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    /// Its images, in the order its file lists them.
    pub images: Vec<Image>,
}

impl Icon {
    /// The icon an icon file holds.
    ///
    /// # Errors
    ///
    /// When `file` is not an icon file, holds no image, or an entry
    /// points past the file's end or at something not an image.
    pub fn parse(file: &[u8]) -> Result<Icon> {
        let mut reader = Reader::new(file, 0);
        let count = header(&mut reader)?;
        let mut images = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let (image, size) = fields(&mut reader)?;
            let at = reader.offset()?;
            images.push(Image { data: image_at(file, at, size)?.to_vec(), ..image });
        }
        Ok(Icon { images })
    }

    /// Each image's width in pixels, in order.
    pub fn sizes(&self) -> Vec<u16> {
        self.images.iter().map(Image::pixels).collect()
    }

    /// The group icon of these images, the `n`th named by the id `n + 1`.
    pub(crate) fn group(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        put16(&mut out, 0);
        put16(&mut out, ICON_TYPE);
        put16(&mut out, bytes::narrow16(self.images.len())?);
        for (n, image) in self.images.iter().enumerate() {
            out.extend_from_slice(&[image.width, image.height, image.colors, 0]);
            put16(&mut out, image.planes);
            put16(&mut out, image.bit_count);
            put32(&mut out, bytes::narrow(image.data.len())?);
            put16(&mut out, image_id(n)?);
        }
        Ok(out)
    }

    /// The icon a group icon describes, each image's bytes found by its id
    /// through `image`.
    pub(crate) fn from_group(group: &[u8], image: impl Fn(u16) -> Result<Vec<u8>>) -> Result<Icon> {
        let mut reader = Reader::new(group, 0);
        let count = header(&mut reader)?;
        let mut images = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let (fields, size) = fields(&mut reader)?;
            let id = reader.u16()?;
            let data = image(id)?;
            if data.len() != size {
                return Err(Error::new(format!("the image {id} holds {} bytes, where its group says {size}", data.len())));
            }
            images.push(Image { data, ..fields });
        }
        Ok(Icon { images })
    }
}

/// The id of the `n`th image, counted from 0. Ids start at 1, as a
/// resource compiler numbers them.
pub(crate) fn image_id(n: usize) -> Result<u16> {
    bytes::narrow16(bytes::add(n, 1)?)
}

/// Reads a header and gives its count of images.
fn header(reader: &mut Reader<'_>) -> Result<u16> {
    let reserved = reader.u16()?;
    let kind = reader.u16()?;
    let count = reader.u16()?;
    if reserved != 0 || kind != ICON_TYPE {
        return Err(Error::new("not an icon: its header is not that of an icon"));
    }
    if count == 0 {
        return Err(Error::new("the icon holds no image"));
    }
    Ok(count)
}

/// Reads the fields an entry and a member share, and the image's length.
fn fields(reader: &mut Reader<'_>) -> Result<(Image, usize)> {
    let width = reader.u8()?;
    let height = reader.u8()?;
    let colors = reader.u8()?;
    let _reserved = reader.u8()?;
    let planes = reader.u16()?;
    let bit_count = reader.u16()?;
    let size = reader.offset()?;
    Ok((Image { width, height, colors, planes, bit_count, data: Vec::new() }, size))
}

/// The image of `size` bytes at `at` in `file`, which must be a PNG
/// stream or a bitmap.
fn image_at(file: &[u8], at: usize, size: usize) -> Result<&[u8]> {
    let data = bytes::span(file, at, size)?;
    let png = data.starts_with(&PNG_SIGNATURE);
    let bitmap = bytes::span(data, 0, U32).is_ok_and(|b| b == BITMAP_HEADER.to_le_bytes());
    if png || bitmap { Ok(data) } else { Err(Error::new(format!("the image at {at} is neither a PNG stream nor a bitmap"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server program's icon, as committed.
    const TURBORELD: &[u8] = include_bytes!("../../turboreld/turboreld.ico");

    /// An icon file of one bitmap image, `image` its bytes.
    fn one(kind: u16, count: u16, image: &[u8]) -> Vec<u8> {
        let mut file = Vec::new();
        for field in [0, kind, count] {
            put16(&mut file, field);
        }
        file.extend_from_slice(&[16, 16, 0, 0]);
        put16(&mut file, 1);
        put16(&mut file, 32);
        put32(&mut file, u32::try_from(image.len()).unwrap());
        put32(&mut file, 22);
        file.extend_from_slice(image);
        file
    }

    /// Verifies: [DESIGN] D1600 the server program's icon holds the sizes
    /// the program's icon has on Windows, 16 to 256 pixels, each with 32
    /// bits per pixel, as PNG streams.
    #[test]
    fn the_committed_icon_has_every_size() {
        let icon = Icon::parse(TURBORELD).unwrap();
        assert_eq!(icon.sizes(), [16, 24, 32, 48, 64, 128, 256]);
        assert!(icon.images.iter().all(|i| i.bit_count == 32 && i.planes == 1 && i.data.starts_with(&PNG_SIGNATURE)));
        assert_eq!(icon.images.last().unwrap().width, 0);
    }

    /// Verifies: [DESIGN] D1601 a bitmap image is read as well as a PNG
    /// stream, and a file that is no icon, holds no image, points past
    /// its end or at something not an image is refused.
    #[test]
    fn only_a_whole_icon_is_read() {
        let bitmap = [40, 0, 0, 0, 9, 9];
        assert_eq!(Icon::parse(&one(1, 1, &bitmap)).unwrap().images[0].data, bitmap);
        assert!(Icon::parse(&one(2, 1, &bitmap)).unwrap_err().message().contains("not an icon"));
        assert!(Icon::parse(&one(1, 0, &bitmap)).unwrap_err().message().contains("no image"));
        assert!(Icon::parse(&one(1, 2, &bitmap)).is_err());
        assert!(Icon::parse(&one(1, 1, b"GIF89a")).unwrap_err().message().contains("neither"));
        let mut short = one(1, 1, &bitmap);
        short.pop();
        assert!(Icon::parse(&short).unwrap_err().message().contains("past the end"));
        assert!(Icon::parse(&[0, 0, 1]).is_err());
    }

    /// Verifies: [DESIGN] D1601 a group icon names its images 1 to n and
    /// gives each one's fields and length, so the icon it describes reads
    /// back whole, and a group whose image is not the length it says is
    /// refused.
    #[test]
    fn a_group_describes_its_icon() {
        let icon = Icon::parse(TURBORELD).unwrap();
        let group = icon.group().unwrap();
        assert_eq!(Some(group.len()), icon.images.len().checked_mul(14).and_then(|n| n.checked_add(6)));
        let back = Icon::from_group(&group, |id| Ok(icon.images[usize::from(id.checked_sub(1).unwrap())].data.clone())).unwrap();
        assert_eq!(back, icon);
        let short = Icon::from_group(&group, |id| Ok(vec![0; usize::from(id)]));
        assert!(short.unwrap_err().message().contains("where its group says"));
        assert!(Icon::from_group(&group, |_| Err(Error::new("gone"))).is_err());
        assert_eq!(image_id(0).unwrap(), 1);
        assert!(image_id(usize::from(u16::MAX)).is_err());
    }
}
