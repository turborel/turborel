//! Little-endian fields of Windows' file formats, read and written with
//! every offset and length checked (RULES.md R-ERR-1, R-NUM-1). Icon
//! files, resource trees, object files and programs all store their
//! integers little-endian.

use std::mem::size_of;

use crate::error::{Error, Result};

/// Reads fields one after another from a position in some bytes.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// A reader of `data` from `at`.
    pub(crate) fn new(data: &'a [u8], at: usize) -> Self {
        Self { data, at }
    }

    /// Where the next field starts.
    pub(crate) fn position(&self) -> usize {
        self.at
    }

    /// The next `len` bytes.
    pub(crate) fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let bytes = span(self.data, self.at, len)?;
        self.at = add(self.at, len)?;
        Ok(bytes)
    }

    /// The next byte.
    pub(crate) fn u8(&mut self) -> Result<u8> {
        let [byte] = self.array()?;
        Ok(byte)
    }

    /// The next 16-bit field.
    pub(crate) fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    /// The next 32-bit field.
    pub(crate) fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    /// The next 32-bit field, as a length or an offset.
    pub(crate) fn offset(&mut self) -> Result<usize> {
        self.u32().and_then(widen)
    }

    /// The next `N` bytes.
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let bytes = self.take(N)?;
        <[u8; N]>::try_from(bytes).map_err(|_| Error::new(format!("a field of {N} bytes is {} long", bytes.len())))
    }
}

/// The `len` bytes of `data` from `at`.
pub(crate) fn span(data: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    let end = add(at, len)?;
    data.get(at..end).ok_or_else(|| Error::new(format!("{len} bytes at {at} run past the end of {} bytes", data.len())))
}

/// `a + b`, failing on overflow.
pub(crate) fn add(a: usize, b: usize) -> Result<usize> {
    a.checked_add(b).ok_or_else(|| Error::new("an offset overflows"))
}

/// `a * b`, failing on overflow.
pub(crate) fn mul(a: usize, b: usize) -> Result<usize> {
    a.checked_mul(b).ok_or_else(|| Error::new("a size overflows"))
}

/// `n` rounded up to a multiple of `to`, which is not 0.
pub(crate) fn align(n: usize, to: usize) -> Result<usize> {
    let over = n.checked_rem(to).ok_or_else(|| Error::new("an alignment is 0"))?;
    if over == 0 { Ok(n) } else { add(n, to.saturating_sub(over)) }
}

/// `n` as a 32-bit field.
pub(crate) fn narrow(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| Error::new(format!("{n} does not fit a 32-bit field")))
}

/// `n` as a 16-bit field.
pub(crate) fn narrow16(n: usize) -> Result<u16> {
    u16::try_from(n).map_err(|_| Error::new(format!("{n} does not fit a 16-bit field")))
}

/// A 32-bit field as a length or an offset.
pub(crate) fn widen(n: u32) -> Result<usize> {
    usize::try_from(n).map_err(|_| Error::new(format!("{n} does not fit this machine's addresses")))
}

/// Appends a 16-bit field.
pub(crate) fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Appends a 32-bit field.
pub(crate) fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Appends zeros until the length of `out` is a multiple of `to`.
pub(crate) fn pad(out: &mut Vec<u8>, to: usize) -> Result<()> {
    let end = align(out.len(), to)?;
    out.resize(end, 0);
    Ok(())
}

/// Bytes of a 16-bit field.
pub(crate) const U16: usize = size_of::<u16>();
/// Bytes of a 32-bit field.
pub(crate) const U32: usize = size_of::<u32>();

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] D1601 fields are read little-endian one after
    /// another, and a field past the end is refused, not read short.
    #[test]
    fn fields_are_read_in_order_and_never_past_the_end() {
        let data = [1, 2, 3, 4, 5, 6, 7];
        let mut reader = Reader::new(&data, 0);
        assert_eq!(reader.u8().unwrap(), 1);
        assert_eq!(reader.u16().unwrap(), 0x0302);
        assert_eq!(reader.u32().unwrap(), 0x0706_0504);
        assert!(reader.u8().is_err());
        assert!(Reader::new(&data, 6).u16().is_err());
        assert!(Reader::new(&data, usize::MAX).u8().is_err());
        assert_eq!(Reader::new(&data, 3).offset().unwrap(), 0x0706_0504);
    }

    /// Verifies: [DESIGN] D1601 sizes round up to their alignment, and
    /// sums, products and narrowings that do not fit are refused.
    #[test]
    fn arithmetic_is_checked() {
        assert_eq!(align(0, 8).unwrap(), 0);
        assert_eq!(align(9, 8).unwrap(), 16);
        assert_eq!(align(16, 8).unwrap(), 16);
        assert!(align(1, 0).is_err());
        assert!(align(usize::MAX, 8).is_err());
        assert!(add(usize::MAX, 1).is_err());
        assert!(mul(usize::MAX, 2).is_err());
        assert_eq!(narrow16(65_535).unwrap(), u16::MAX);
        assert!(narrow16(65_536).is_err());
        assert!(narrow(usize::try_from(u32::MAX).unwrap().checked_add(1).unwrap()).is_err());
        let mut out = vec![1];
        pad(&mut out, 4).unwrap();
        put16(&mut out, 0x0201);
        put32(&mut out, 0x0605_0403);
        assert_eq!(out, [1, 0, 0, 0, 1, 2, 3, 4, 5, 6]);
        assert!(span(&out, 9, 2).is_err());
    }
}
