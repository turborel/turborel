//! \[DESIGN\] MurmurHash3's 64-bit finalizer (RULES.md D30). It is Austin
//! Appleby's, placed by its author in the public domain (SMHasher,
//! `src/MurmurHash3.cpp`).

/// MurmurHash3's 64-bit finalizer. Every input bit affects every output
/// bit, and distinct inputs give distinct outputs.
pub fn fmix64(mut k: u64) -> u64 {
    k ^= k >> 33_u32;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33_u32;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^= k >> 33_u32;
    k
}

// Unit tests of the finalizer (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
