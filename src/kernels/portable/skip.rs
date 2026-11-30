//! \[DESIGN\] The portable body of the kernel that skips the codes a
//! machine reads with no change of state (RULES.md D1359), the reference
//! the wider bodies are held to.
//!
//! Codes are bytes, and one of them, the escape, quotes the byte after
//! it. A skip stops at the first byte that is a code of one set or a
//! quoted byte of another, the bytes that change the machine's state. A
//! set of byte values is held as the truffle of Hyperscan (Wang et al.,
//! "Hyperscan: A Fast Multi-pattern Regex Matcher for Modern CPUs", NSDI
//! 2019) holds one. It is two tables of 16 octets picked by the value's
//! high bit and read at its low four bits. The octet's bit of the value's
//! three bits above them tells whether it is held. A table look-up of a
//! vector's bytes reads the tables so, a vector at a time.

/// A set of byte values, as two tables of 16 octets. A value below 128 is
/// in `low`, else in `high`, at its low four bits, as the bit of its next
/// three.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ByteSet {
    /// Of the values below 128.
    pub low: [u8; 16],
    /// Of the values from 128.
    pub high: [u8; 16],
}

impl ByteSet {
    /// The set of the values `holds` holds.
    pub fn of(holds: impl Fn(u8) -> bool) -> ByteSet {
        let mut set = ByteSet::default();
        for value in (0..=u8::MAX).filter(|&v| holds(v)) {
            let (table, at, bit) = set.place(value);
            if let Some(octet) = table.get_mut(at) {
                *octet |= bit;
            }
        }
        set
    }

    /// Whether it holds `value`.
    pub fn holds(&self, value: u8) -> bool {
        let table = if value < 0x80 { &self.low } else { &self.high };
        table.get(usize::from(value & 0x0F)).is_some_and(|&octet| octet & bit(value) != 0)
    }

    /// The table of `value`, the place in it, and its bit there.
    fn place(&mut self, value: u8) -> (&mut [u8; 16], usize, u8) {
        let table = if value < 0x80 { &mut self.low } else { &mut self.high };
        (table, usize::from(value & 0x0F), bit(value))
    }
}

/// The bit of `value` in its table's octet, which is that of its three
/// bits above the low four.
fn bit(value: u8) -> u8 {
    1_u8.checked_shl(u32::from((value >> 4_u32) & 7)).unwrap_or(0)
}

/// \[DESIGN\] (RULES.md D1359) Where a skip of codes stops. It holds the
/// byte that quotes the next, the codes that change the state, and the
/// quoted bytes that do. An escape that is not quoted changes nothing itself,
/// whether `coded` holds it or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stops {
    /// The byte that quotes the byte after it.
    pub escape: u8,
    /// The codes, not quoted, that change the state.
    pub coded: ByteSet,
    /// The bytes, quoted, that change it.
    pub quoted: ByteSet,
}

/// As `Kernels::skip_codes`, the first place below `len` of `codes`, read
/// from a byte not quoted, whose byte is one `stops` stops at, and
/// whether it is quoted. Else it is `len`, or the end of `codes` if
/// sooner, and whether a byte there would be quoted, as the codes end in
/// an escape not quoted. The bytes past `len` are never judged.
pub fn skip_codes(codes: &[u8], len: usize, stops: &Stops) -> (usize, bool) {
    let mut quoted = false;
    for (at, &code) in codes.iter().enumerate().take(len) {
        if quoted {
            if stops.quoted.holds(code) {
                return (at, true);
            }
            quoted = false;
        } else if code == stops.escape {
            quoted = true;
        } else if stops.coded.holds(code) {
            return (at, false);
        }
    }
    (len.min(codes.len()), quoted)
}

// Unit tests of the set's tables, and of the skip against a byte by byte
// reading (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
