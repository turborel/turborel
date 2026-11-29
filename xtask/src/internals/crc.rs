//! CRC-64/XZ, the seal of a target of the Internals volume (RULES.md
//! R-DOC-10). Its parameters are those of the CRC RevEng catalogue entry of
//! that name, which `src/hash/crc.rs` also implements. xtask uses only std
//! (R-TOOL-2), so it cannot call the library, and this is a port of the same
//! model, Williams' (1993), computed a bit at a time. The texts sealed are
//! small, so a table buys nothing here. The catalogue's check value is the
//! test that the port is exact.

/// ECMA-182's polynomial, reflected, as CRC-64/XZ uses it (the catalogue
/// gives it unreflected, 0x42f0e1eba9ea3693).
const POLY_REFLECTED: u64 = 0xc96c_5795_d787_0f42;
/// The register before the first byte, and what the last is XORed with.
const INIT_AND_XOROUT: u64 = u64::MAX;
/// Bits in a byte, each one step of the register.
const BITS: u32 = 8;

/// The CRC-64/XZ of `bytes`.
pub fn crc64_xz(bytes: &[u8]) -> u64 {
    let mut crc = INIT_AND_XOROUT;
    for &byte in bytes {
        crc ^= u64::from(byte);
        for _ in 0..BITS {
            // All ones when the low bit is set, else zero: the polynomial is
            // XORed in exactly when a one is shifted out.
            let mask = 0_u64.wrapping_sub(crc & 1);
            crc = crc.wrapping_shr(1) ^ (POLY_REFLECTED & mask);
        }
    }
    crc ^ INIT_AND_XOROUT
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [TOOL] R-DOC-10 the seal is CRC-64/XZ exactly. The CRC
    /// RevEng catalogue gives its check value, the CRC of the ASCII bytes
    /// "123456789", as 0x995dc9bbdf1939fa, and the CRC of no bytes is zero.
    #[test]
    fn crc64_xz_gives_the_catalogue_check_value() {
        assert_eq!(crc64_xz(b"123456789"), 0x995d_c9bb_df19_39fa);
        assert_eq!(crc64_xz(b""), 0);
    }
}
