//! \[DESIGN\] Reading and writing the fields of stored formats (RULES.md
//! D30), and of a server's messages (D42). Every integer is little-endian,
//! and every string is its length then its UTF-8 bytes, so bytes written on
//! one machine read the same on any other. A read past the end or a
//! malformed field is corruption (SQLCODE -916). In a message received it
//! is a connection failure (-919, SQLSTATE 08006). It is never a panic.

use crate::error::{Code, Result, SqlError, SqlState};
use crate::value::types::{MAX_TYPE_NESTING, SqlType, TypeRegistry};

/// Appends fields to a buffer.
pub trait Put {
    /// A byte.
    fn put_u8(&mut self, v: u8);
    /// Four bytes.
    fn put_u32(&mut self, v: u32);
    /// Eight bytes.
    fn put_u64(&mut self, v: u64);
    /// Sixteen bytes.
    fn put_i128(&mut self, v: i128);
    /// The length, as a `u32`, then the bytes. It is for a field a limit
    /// keeps within `u32::MAX` bytes, such as a name or a value of a type
    /// of a bounded length. A longer one's length would be clamped, so a
    /// field of no such limit is written by `put_counted`.
    fn put_bytes(&mut self, v: &[u8]);
    /// As `put_bytes`, of a field of any length.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if it is longer than `u32::MAX` bytes, which no length
    /// written holds. Nothing is written then.
    fn put_counted(&mut self, v: &[u8]) -> Result<()>;
    /// As `put_bytes`, of the string's UTF-8.
    fn put_str(&mut self, v: &str);
}

impl Put for Vec<u8> {
    fn put_u8(&mut self, v: u8) {
        self.push(v);
    }
    fn put_u32(&mut self, v: u32) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn put_u64(&mut self, v: u64) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn put_i128(&mut self, v: i128) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn put_bytes(&mut self, v: &[u8]) {
        self.put_u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
        self.extend_from_slice(v);
    }
    fn put_counted(&mut self, v: &[u8]) -> Result<()> {
        self.put_u32(counted(v.len())?);
        self.extend_from_slice(v);
        Ok(())
    }
    fn put_str(&mut self, v: &str) {
        self.put_bytes(v.as_bytes());
    }
}

/// \[DESIGN\] (RULES.md D30) Checks that `n`, the count of the entries or
/// bytes of `what`, is one a stored `u32` holds. Each image and record is
/// checked so once before it is encoded, so its encoder stays infallible
/// and writes each count by `count_of`.
///
/// # Errors
///
/// SQLCODE -900 if `n` is past `u32::MAX`, a limit of the formats.
pub fn fits(n: usize, what: &str) -> Result<()> {
    fits_within(n, usize::try_from(u32::MAX).unwrap_or(usize::MAX), what)
}

/// As `fits`, `n` checked to be at most `limit`, which a test may make
/// small.
///
/// # Errors
///
/// SQLCODE -900 if `n` is past `limit`.
pub fn fits_within(n: usize, limit: usize, what: &str) -> Result<()> {
    if n <= limit {
        return Ok(());
    }
    Err(SqlError::new(Code::Unsupported, format!("[DESIGN] {what} holds {n}, more than the {limit} a stored count holds (RULES.md D30)")))
}

/// \[DESIGN\] (RULES.md D30) The count `n` as a stored `u32`. Its image or
/// record was checked by `fits` before it was encoded, so `n` is never past
/// `u32::MAX`, and the count is never cut there.
pub fn count_of(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The count a field of `len` bytes is written with, if a `u32` holds it.
fn counted(len: usize) -> Result<u32> {
    u32::try_from(len).map_err(|_| {
        SqlError::new(
            Code::Unsupported,
            format!("[DESIGN] a field of {len} bytes is longer than the {} a stored length holds (RULES.md D30)", u32::MAX),
        )
    })
}

/// Reads fields from bytes, front to back.
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    /// What is being read, for messages.
    what: &'static str,
    /// Whether they were received from a connection, not read from storage.
    received: bool,
    /// The kinds of type beyond the standard that a value or type read may
    /// be of, by name, if any (`value::types`).
    types: Option<&'a TypeRegistry>,
    /// How deep within arrays and rows it reads (`nested`).
    depth: usize,
}

impl<'a> Reader<'a> {
    /// A reader of `bytes`, which hold a `what`.
    pub fn new(bytes: &'a [u8], what: &'static str) -> Reader<'a> {
        Reader { bytes, at: 0, what, received: false, types: None, depth: 0 }
    }

    /// A reader of `bytes` received from a connection, which hold a `what`.
    pub fn received(bytes: &'a [u8], what: &'static str) -> Reader<'a> {
        Reader { bytes, at: 0, what, received: true, types: None, depth: 0 }
    }

    /// This reader, finding among `types` the kind of each value or type
    /// beyond the standard that it reads.
    #[must_use]
    pub fn with_types(self, types: &'a TypeRegistry) -> Reader<'a> {
        Reader { types: Some(types), ..self }
    }

    /// \[EXTENSION\] A reader of what is left, finding kinds among `types`,
    /// as a catalog reads its extensions' types before its tables (RULES.md
    /// D223). `rejoin` then takes this one past what it read.
    pub fn with_more_types<'b>(&self, types: &'b TypeRegistry) -> Reader<'b>
    where
        'a: 'b,
    {
        Reader { bytes: self.bytes, at: self.at, what: self.what, received: self.received, types: Some(types), depth: self.depth }
    }

    /// Takes it past what `other`, made by `with_more_types`, read.
    pub fn rejoin(&mut self, other: &Reader<'_>) {
        self.at = other.at;
    }

    /// The kinds of type beyond the standard it finds values and types
    /// among, if any.
    pub fn types(&self) -> Option<&'a TypeRegistry> {
        self.types
    }

    /// The kind of type beyond the standard named `name`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no such kind is registered where the bytes are read.
    /// A type's plug-in is registered before the database is opened, as a
    /// storage engine is (RULES.md D53).
    pub fn kind(&self, name: &str) -> Result<&'static dyn SqlType> {
        self.types.and_then(|t| t.get(name)).ok_or_else(|| {
            SqlError::new(
                Code::Api,
                format!("[DESIGN] {} names the type {name}, which no plug-in registered: register it before opening", self.what),
            )
        })
    }

    /// `read` of a part nested within what it reads, such as an array's
    /// element or a row's field, of a value or of a type.
    ///
    /// # Errors
    ///
    /// `corrupt`'s if parts are nested more than `MAX_TYPE_NESTING` deep,
    /// and `read`'s.
    pub fn nested<T>(&mut self, read: impl FnOnce(&mut Reader<'a>) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_TYPE_NESTING {
            return Err(self.corrupt("its arrays and rows are nested too deep"));
        }
        self.depth = self.depth.saturating_add(1);
        let read = read(self);
        self.depth = self.depth.saturating_sub(1);
        read
    }

    /// The error for a malformed `what`, at the current offset. It is
    /// built out of line, so each read above stays small enough to inline
    /// into the loops that call it (RULES.md D2880).
    #[cold]
    #[inline(never)]
    pub fn corrupt(&self, why: &str) -> SqlError {
        if self.received {
            let msg = format!("[DESIGN] a {} received is malformed at byte {}: {why}", self.what, self.at);
            return SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_FAILURE);
        }
        SqlError::new(Code::Corrupt, format!("[DESIGN] a stored {} is malformed at byte {}: {why}", self.what, self.at))
    }

    /// The next `n` bytes.
    ///
    /// # Errors
    ///
    /// `corrupt`'s, if fewer are left.
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&end| end <= self.bytes.len()).ok_or_else(|| self.corrupt("it ends too soon"))?;
        let taken = self.bytes.get(self.at..end).ok_or_else(|| self.corrupt("it ends too soon"))?;
        self.at = end;
        Ok(taken)
    }

    /// The bytes left, all taken.
    pub fn rest(&mut self) -> &'a [u8] {
        let rest = self.bytes.get(self.at..).unwrap_or_default();
        self.at = self.bytes.len();
        rest
    }

    #[inline]
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let taken = self.take(N)?;
        <[u8; N]>::try_from(taken).map_err(|_| self.corrupt("it ends too soon"))
    }

    /// A byte.
    ///
    /// # Errors
    ///
    /// `corrupt`'s, if none is left. So it is for each read below.
    #[inline]
    pub fn u8(&mut self) -> Result<u8> {
        Ok(u8::from_le_bytes(self.array()?))
    }
    /// Four bytes.
    ///
    /// # Errors
    ///
    /// As `u8`.
    #[inline]
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    /// Eight bytes.
    ///
    /// # Errors
    ///
    /// As `u8`.
    #[inline]
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    /// Sixteen bytes.
    ///
    /// # Errors
    ///
    /// As `u8`.
    #[inline]
    pub fn i128(&mut self) -> Result<i128> {
        Ok(i128::from_le_bytes(self.array()?))
    }

    /// Bytes written by `put_bytes`.
    ///
    /// # Errors
    ///
    /// As `u8`.
    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(self.u32()?).map_err(|_| self.corrupt("a length is too long"))?;
        self.take(len)
    }

    /// A string written by `put_str`.
    ///
    /// # Errors
    ///
    /// As `u8`, or if it is not UTF-8.
    pub fn str(&mut self) -> Result<String> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes.to_vec()).map_err(|_| self.corrupt("a string is not UTF-8"))
    }

    /// How many bytes were read. It is where the next field begins, so a
    /// caller can keep where a field lies rather than copy it out.
    pub fn position(&self) -> usize {
        self.at
    }

    /// Whether every byte was read. A message's optional fields after its
    /// required ones are read while any are left.
    pub fn at_end(&self) -> bool {
        self.at >= self.bytes.len()
    }

    /// Checks that every byte was read.
    ///
    /// # Errors
    ///
    /// `corrupt`'s, if one was not.
    pub fn finish(&self) -> Result<()> {
        if self.at == self.bytes.len() {
            return Ok(());
        }
        Err(self.corrupt("bytes follow its end"))
    }
}

#[cfg(test)]
mod tests;
