//! \[DESIGN\] A database's kernels (RULES.md D354, D460). They are the
//! portable ones built in, or one set a crate registers in their place,
//! such as `turborel-simd`'s, before the database opens its tables. A
//! second registration is refused. EXECUTOR.KERNELS names the set a
//! statement runs on, read as it begins. `PORTABLE` forces the built-in
//! bodies, to diagnose a registered set. Any other value, the default
//! empty one among them, runs the registered set, or the portable one if
//! none is. The setting is the executor's alone. A table of the column
//! store decodes and judges on the set registered, which it takes as it
//! opens (RULES.md D570), and SET leaves it as it is.
//!
//! The set registered also sums the built-in vector metrics, with the
//! vector indexes and quantizers that measure by them (RULES.md D571).
//! Where STORAGE.CHECKSUM names CRC-32/ISCSI, the set's CRC-32C kernel
//! checksums the files (RULES.md D572). XXH3-64 and XXH3-128, the default
//! checksum among them, run their stripes on the set's loops wherever a
//! file, a spill area's page or a page kept in memory is checksummed
//! (RULES.md D3840). Each function keeps its id, name and digests, so
//! every file reads as before.

use std::sync::Arc;

use super::{Database, State, api};
use crate::error::Result;
use crate::hash::crc::CRC32_ISCSI;
use crate::hash::xxhash::{self, XXH3_64, XXH3_64_NAME, XXH3_128, XXH3_128_NAME};
use crate::hash::{Digest, HashFunction, HashId};
use crate::kernels::{Kernels, PORTABLE, Portable};
use crate::settings::EXECUTOR_KERNELS;
use crate::value::Value;

impl Database {
    /// \[EXTENSION\] Registers `kernels`, the batches' primitives, in place
    /// of the portable ones, before the database is opened from its files,
    /// as an encoding is registered (RULES.md D354, D460).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a set is registered already, or the database is
    /// closed.
    pub fn register_kernels(&self, kernels: Box<dyn Kernels>) -> Result<()> {
        let kernels: Arc<dyn Kernels> = Arc::from(kernels);
        self.change(|st| {
            let held = st.functions.kernels().name();
            if held != PORTABLE {
                return Err(api(format!("[DESIGN] the kernels {held} are registered; a database takes one set")));
            }
            st.functions.set_kernels(Arc::clone(&kernels));
            for engine in st.engines.values() {
                engine.use_kernels(Arc::clone(&kernels));
            }
            st.vectors.use_kernels(Arc::clone(&kernels));
            let on: [Arc<dyn HashFunction>; 3] =
                [Arc::new(Crc32c(Arc::clone(&kernels))), Arc::new(Xxh3On(Arc::clone(&kernels))), Arc::new(Xxh128On(Arc::clone(&kernels)))];
            for hash in &mut st.hashes {
                if let Some(replaced) = on.iter().find(|h| h.id() == hash.id()) {
                    *hash = Arc::clone(replaced);
                }
            }
            // [DESIGN] RULES.md D3840. A spill area's pages and pages kept
            // in memory are checksummed by XXH3-64 alone, on these loops.
            let [_, xxh3, _] = on;
            st.pages.use_checksum(Arc::clone(&xxh3));
            st.work.use_checksum(xxh3);
            Ok(())
        })
    }
}

/// The kernels a statement of `st` runs on, as EXECUTOR.KERNELS chooses.
/// They are the portable ones if it says `PORTABLE`, else the registered
/// set.
pub(crate) fn chosen(st: &State) -> Arc<dyn Kernels> {
    if let Value::Char(name) = st.settings.get(EXECUTOR_KERNELS)
        && name.trim().eq_ignore_ascii_case(PORTABLE)
    {
        return Arc::new(Portable);
    }
    st.functions.kernels_shared()
}

/// \[DESIGN\] CRC-32/ISCSI checksummed by a set's CRC-32C kernel (RULES.md
/// D572), with the built-in function's id, name and digest, least
/// significant byte first, each bit the same.
struct Crc32c(Arc<dyn Kernels>);

/// The bytes of a CRC-32 digest.
const CRC32_BYTES: usize = 4;

impl HashFunction for Crc32c {
    fn id(&self) -> HashId {
        CRC32_ISCSI.id
    }
    fn name(&self) -> &'static str {
        CRC32_ISCSI.name
    }
    fn digest_len(&self) -> usize {
        CRC32_BYTES
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        // CRC-32/ISCSI's starting value and final exclusive or are each all
        // ones, and its register is reflected, as the kernel keeps it.
        let register = parts.iter().fold(u32::MAX, |r, part| self.0.crc32c(r, part));
        Digest::from_le(u64::from(register ^ u32::MAX), CRC32_BYTES).unwrap_or_default()
    }
}

/// \[DESIGN\] XXH3-64 whose stripes a set's loops run (RULES.md D3840),
/// with the built-in function's id, name and digest, each bit the same.
struct Xxh3On(Arc<dyn Kernels>);

impl HashFunction for Xxh3On {
    fn id(&self) -> HashId {
        XXH3_64
    }
    fn name(&self) -> &'static str {
        XXH3_64_NAME
    }
    fn digest_len(&self) -> usize {
        size_of::<u64>()
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        xxhash::digest64_on(&*self.0, parts)
    }
}

/// \[DESIGN\] XXH3-128 whose stripes a set's loops run, as `Xxh3On`.
struct Xxh128On(Arc<dyn Kernels>);

impl HashFunction for Xxh128On {
    fn id(&self) -> HashId {
        XXH3_128
    }
    fn name(&self) -> &'static str {
        XXH3_128_NAME
    }
    fn digest_len(&self) -> usize {
        size_of::<u128>()
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        xxhash::digest128_on(&*self.0, parts)
    }
}
