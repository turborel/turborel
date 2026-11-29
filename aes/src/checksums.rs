//! \[EXTENSION\] Cryptographic hash functions, as `HashFunction`s (RULES.md
//! D26, D30), from aws-lc-rs, selected for a database's files by
//! STORAGE.CHECKSUM as it is created.
//!
//! - SHA-256 [FIPS 180-4] gives a checksum no accident matches, nor any
//!   change a forger makes without writing the checksum again. One who can
//!   rewrite a file can rewrite its checksums too, as they are of nothing
//!   secret.
//! - SHA-512 [FIPS 180-4] is the same with a digest of 512 bits, for
//!   whoever's rules ask for it.
//! - HMAC-SHA-256 [RFC 2104] gives a checksum keyed by a key of a keyring,
//!   so a forger without the key cannot match it. Its key is HKDF-SHA256
//!   [RFC 5869] of the named key with info of its own, so a key named for
//!   an encryption too gives each a key of its own. A file records the
//!   function's id and the key's name, never the key. Each digest is
//!   checked with the key it names (`HashFunction::keyed_by`), so a file
//!   whose key the keyring holds other bytes for fails its checksums and is
//!   refused (SQLCODE -916).
//!
//! None of them stops a forger from putting back a page or block the
//! database once wrote at the same place, as its checksums are the
//! database's own.

use std::sync::Arc;

use aws_lc_rs::digest::{self, Algorithm, SHA256, SHA512};
use aws_lc_rs::hkdf::{HKDF_SHA256, Salt};
use aws_lc_rs::hmac::{self, HMAC_SHA256};
use turborel::error::{Code, Result, SqlError};
use turborel::hash::{Digest, HashFunction, HashId};

use crate::keyring::{KEY_BYTES, Keyring, valid_key_name};
use crate::sealer::{Length, failed};

/// \[EXTENSION\] SHA-256's id in file formats, never changed or reused
/// (RULES.md D30).
pub const SHA256_ID: HashId = HashId(11);
/// SHA-256's name, as FIPS 180-4 writes it.
pub const SHA256_NAME: &str = "SHA-256";
/// \[EXTENSION\] HMAC-SHA-256's id in file formats, never changed or
/// reused (RULES.md D30).
pub const HMAC_SHA256_ID: HashId = HashId(12);
/// HMAC-SHA-256's name.
pub const HMAC_SHA256_NAME: &str = "HMAC-SHA-256";
/// \[EXTENSION\] SHA-512's id in file formats, never changed or reused
/// (RULES.md D30).
pub const SHA512_ID: HashId = HashId(13);
/// SHA-512's name, as FIPS 180-4 writes it.
pub const SHA512_NAME: &str = "SHA-512";
/// Bytes of a digest of SHA-256 or HMAC-SHA-256, 256 bits.
const SHA256_BYTES: usize = 32;
/// Bytes of a digest of SHA-512, 512 bits.
const SHA512_BYTES: usize = 64;
/// What HKDF derives an HMAC key for.
const INFO: &[u8] = b"turborel HMAC-SHA-256 checksum key";

/// \[EXTENSION\] SHA-256 [FIPS 180-4], named "SHA-256".
pub struct Sha256;

impl HashFunction for Sha256 {
    fn id(&self) -> HashId {
        SHA256_ID
    }
    fn name(&self) -> &'static str {
        SHA256_NAME
    }
    fn digest_len(&self) -> usize {
        SHA256_BYTES
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        digest_of(&SHA256, parts)
    }
}

/// \[EXTENSION\] SHA-512 [FIPS 180-4], named "SHA-512".
pub struct Sha512;

impl HashFunction for Sha512 {
    fn id(&self) -> HashId {
        SHA512_ID
    }
    fn name(&self) -> &'static str {
        SHA512_NAME
    }
    fn digest_len(&self) -> usize {
        SHA512_BYTES
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        digest_of(&SHA512, parts)
    }
}

/// The digest of `parts`, concatenated, by `algorithm`. It is never more
/// than `MAX_DIGEST_BYTES`, which is SHA-512's, so `Digest::new` takes it.
fn digest_of(algorithm: &'static Algorithm, parts: &[&[u8]]) -> Digest {
    let mut context = digest::Context::new(algorithm);
    for part in parts {
        context.update(part);
    }
    Digest::new(context.finish().as_ref()).unwrap_or_default()
}

/// \[EXTENSION\] HMAC-SHA-256 [RFC 2104], named "HMAC-SHA-256", keyed by a
/// key of a keyring.
pub struct HmacSha256 {
    key: hmac::Key,
    /// The keyring its key came from, and the key's name, to key it by
    /// another (`HashFunction::keyed_by`). It is none when keyed by bytes.
    keyring: Option<(Arc<dyn Keyring>, String)>,
}

impl HmacSha256 {
    /// HMAC-SHA-256 keyed by the key `name` of `keyring`, through HKDF.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `name` names no key the keyring has. The keyring's
    /// errors. SQLCODE -915 if the key cannot be derived.
    pub fn new(keyring: Arc<dyn Keyring>, name: &str) -> Result<HmacSha256> {
        let master = valid_key_name(name).then(|| keyring.key(name)).transpose()?.flatten().ok_or_else(|| {
            SqlError::new(
                Code::Api,
                format!("[EXTENSION] {HMAC_SHA256_NAME} needs a key: the keyring ({}) has no key {name:?}", keyring.name()),
            )
        })?;
        let mut bytes = [0_u8; KEY_BYTES];
        let info = [INFO];
        let prk = Salt::new(HKDF_SHA256, &[]).extract(&master);
        prk.expand(&info, Length).and_then(|okm| okm.fill(&mut bytes)).map_err(|_| failed(HMAC_SHA256_NAME, "deriving a key"))?;
        Ok(HmacSha256 { keyring: Some((keyring, name.to_owned())), ..HmacSha256::of_bytes(&bytes) })
    }

    /// HMAC-SHA-256 keyed by `key` itself, for known answers [RFC 4231].
    pub(crate) fn of_bytes(key: &[u8]) -> HmacSha256 {
        HmacSha256 { key: hmac::Key::new(HMAC_SHA256, key), keyring: None }
    }
}

impl HashFunction for HmacSha256 {
    fn id(&self) -> HashId {
        HMAC_SHA256_ID
    }
    fn name(&self) -> &'static str {
        HMAC_SHA256_NAME
    }
    fn digest_len(&self) -> usize {
        SHA256_BYTES
    }
    fn hash_parts(&self, parts: &[&[u8]]) -> Digest {
        let mut context = hmac::Context::with_key(&self.key);
        for part in parts {
            context.update(part);
        }
        Digest::new(context.sign().as_ref()).unwrap_or_default()
    }
    fn keyed(&self) -> bool {
        true
    }
    fn key_name(&self) -> Option<&str> {
        self.keyring.as_ref().map(|(_, name)| name.as_str())
    }
    fn keyed_by(&self, name: &str) -> Result<Arc<dyn HashFunction>> {
        let Some((keyring, _)) = &self.keyring else {
            return Err(SqlError::new(Code::Api, format!("[EXTENSION] {HMAC_SHA256_NAME} keyed by bytes takes no key {name:?}")));
        };
        Ok(Arc::new(HmacSha256::new(Arc::clone(keyring), name)?))
    }
}
