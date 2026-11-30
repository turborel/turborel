//! \[EXTENSION\] An authenticated encryption as an encoding (RULES.md D26,
//! D48), whichever its cipher (`ciphers.rs`). It is named with its key,
//! `AES-256-GCM:NAME` or `ChaCha20-Poly1305:NAME`, by STORAGE.ENCODINGS
//! for every file, or by a table's option ENCODINGS for its rows and their
//! log records. Keys come from a `Keyring` its host gives it, never from
//! the database's files.
//!
//! A cipher's nonces must never repeat under one key. They are drawn at
//! random, by aws-lc-rs for AES-GCM as its FIPS rules require, and here
//! for ChaCha20-Poly1305. That is safe for at most 2^32 encryptions a key,
//! and a database rewrites its pages more often than that over its life.
//! So a page is encrypted with a subkey, HKDF-SHA256 [RFC 5869] of the
//! named key, a random salt and the cipher's own info. The salt is drawn
//! anew after `SUBKEY_USES` encryptions. It is kept in what is encrypted,
//! so a reader derives the same subkey. The info differs by cipher, so one
//! key named by both gives each subkeys of its own.
//!
//! ```text
//! encrypted:  VERSION u8 | name length u8 | the key's name | salt, 16 bytes
//!             | nonce, 12 bytes | the input encrypted | tag, 16 bytes
//! ```
//!
//! The authenticated data is the context (where the data is stored, as the
//! encoding contract says) and the key's name. Data moved to another
//! context, or naming another key the keyring holds, fails to decrypt
//! (SQLCODE -916), as does any byte changed. A key the keyring lacks is
//! refused first (SQLCODE -910). Data moved within one context is not
//! refused here. A block file's context is always 0, and a row's is its
//! row id, with no table in it.
//!
//! Data encoded with no key named (`Encoding::encode`, as a spill area's
//! files are written) takes the sealer's ephemeral key. Each `Sealer`
//! draws its own as it is first used, keeps it only in memory, and names it
//! by the empty name. No other sealer, and no later process, reads what it
//! encrypts. A table, or a database's
//! files, always name a key, because `accepts` refuses the empty name.

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use aws_lc_rs::aead::NONCE_LEN;
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Salt};
use turborel::disk::encoding::{Encoding, EncodingId};
use turborel::error::{Code, Result, SqlError};

use crate::ciphers::Cipher;
use crate::keyring::{KEY_BYTES, Keyring, MAX_KEY_NAME, valid_key_name};

/// The format of what it writes.
const VERSION: u8 = 1;
/// Bytes of a salt.
pub(crate) const SALT: usize = 16;
/// Bytes of a tag, AES-256-GCM's and ChaCha20-Poly1305's.
const TAG: usize = 16;
/// \[DESIGN\] Encryptions with one subkey before a new salt is drawn, far
/// fewer than the 2^32 random nonces a key bears.
pub const SUBKEY_USES: u64 = 1 << 30;
/// The name of a sealer's ephemeral key, which no key of a keyring has.
const EPHEMERAL: &str = "";

/// A subkey's length, as HKDF takes it.
pub(crate) struct Length;

impl KeyType for Length {
    fn len(&self) -> usize {
        KEY_BYTES
    }
}

/// A subkey, by its key's name and its salt.
type Subkey = (String, [u8; SALT]);

/// The subkey a key's writes use now.
pub(crate) struct Current<K> {
    salt: [u8; SALT],
    key: Arc<K>,
    pub(crate) uses: u64,
}

/// \[EXTENSION\] An authenticated encryption by the cipher `C`, named as
/// it is, its keys from a keyring. `AesGcm` and `ChaCha20Poly1305` are
/// its two.
pub struct Sealer<C: Cipher> {
    keyring: Arc<dyn Keyring>,
    /// The subkeys derived, by key and salt.
    derived: RwLock<HashMap<Subkey, Arc<C::Key>>>,
    /// The subkey each key's writes use now.
    pub(crate) current: Mutex<HashMap<String, Current<C::Key>>>,
    /// This sealer's ephemeral key, once drawn.
    ephemeral: Mutex<Option<[u8; KEY_BYTES]>>,
    cipher: PhantomData<C>,
}

fn corrupt(name: &str, why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[EXTENSION] {name} data is malformed: {why}"))
}

pub(crate) fn failed(name: &str, what: &str) -> SqlError {
    SqlError::new(Code::Io, format!("[EXTENSION] {name}: {what} failed"))
}

/// The authenticated data of what is stored at `context` with `name`.
fn aad(context: u64, name: &str) -> Vec<u8> {
    let mut aad = context.to_le_bytes().to_vec();
    aad.extend_from_slice(name.as_bytes());
    aad
}

impl<C: Cipher> Sealer<C> {
    /// The encryption, with the keys of `keyring`.
    pub fn new(keyring: Arc<dyn Keyring>) -> Sealer<C> {
        Sealer { keyring, derived: RwLock::default(), current: Mutex::default(), ephemeral: Mutex::default(), cipher: PhantomData }
    }

    /// The key named `name`, from the keyring. If `name` is empty, it is
    /// this sealer's ephemeral key, drawn as it is first used.
    fn master(&self, name: &str) -> Result<[u8; KEY_BYTES]> {
        if name.is_empty() {
            return self.ephemeral();
        }
        self.keyring
            .key(name)?
            .ok_or_else(|| SqlError::new(Code::Api, format!("[EXTENSION] the keyring ({}) has no key {name}", self.keyring.name())))
    }

    /// This sealer's ephemeral key, drawn once and kept in memory only.
    fn ephemeral(&self) -> Result<[u8; KEY_BYTES]> {
        let mut held = self.ephemeral.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = *held {
            return Ok(key);
        }
        let mut key = [0_u8; KEY_BYTES];
        aws_lc_rs::rand::fill(&mut key).map_err(|_| failed(C::NAME, "drawing an ephemeral key"))?;
        *held = Some(key);
        Ok(key)
    }

    /// The subkey of `name` and `salt`, derived once.
    fn subkey(&self, name: &str, salt: [u8; SALT]) -> Result<Arc<C::Key>> {
        let known = self.derived.read().unwrap_or_else(PoisonError::into_inner).get(&(name.to_owned(), salt)).map(Arc::clone);
        if let Some(key) = known {
            return Ok(key);
        }
        let master = self.master(name)?;
        let mut bytes = [0_u8; KEY_BYTES];
        let info = [C::INFO];
        let prk = Salt::new(HKDF_SHA256, &salt).extract(&master);
        prk.expand(&info, Length).and_then(|okm| okm.fill(&mut bytes)).map_err(|_| failed(C::NAME, "deriving a subkey"))?;
        let key = Arc::new(C::key(&bytes).map_err(|_| failed(C::NAME, "making a key"))?);
        self.derived.write().unwrap_or_else(PoisonError::into_inner).insert((name.to_owned(), salt), Arc::clone(&key));
        Ok(key)
    }

    /// The salt and subkey a write with `name` uses. A new salt is drawn
    /// once the last was used `SUBKEY_USES` times.
    fn for_writing(&self, name: &str) -> Result<([u8; SALT], Arc<C::Key>)> {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(now) = current.get_mut(name).filter(|now| now.uses < SUBKEY_USES) {
            now.uses = now.uses.saturating_add(1);
            return Ok((now.salt, Arc::clone(&now.key)));
        }
        let mut salt = [0_u8; SALT];
        aws_lc_rs::rand::fill(&mut salt).map_err(|_| failed(C::NAME, "drawing a salt"))?;
        let key = self.subkey(name, salt)?;
        current.insert(name.to_owned(), Current { salt, key: Arc::clone(&key), uses: 1 });
        Ok((salt, key))
    }

    /// `input`, at `context`, encrypted with a subkey of the key `name`,
    /// the ephemeral key if empty, appended to `out`.
    fn encrypt(&self, context: u64, name: &str, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let (salt, key) = self.for_writing(name)?;
        let mut sealed = input.to_vec();
        let nonce = C::seal(&key, &aad(context, name), &mut sealed).map_err(|_| failed(C::NAME, "encrypting"))?;
        out.push(VERSION);
        out.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&salt);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(())
    }
}

impl<C: Cipher> Encoding for Sealer<C> {
    fn id(&self) -> EncodingId {
        C::ID
    }

    fn name(&self) -> &'static str {
        C::NAME
    }

    /// The version, the name's length and the name, the salt, the nonce
    /// and the tag.
    fn overhead(&self, argument: &str) -> usize {
        argument.len().saturating_add(2 + SALT + NONCE_LEN + TAG)
    }

    fn confidential(&self) -> bool {
        true
    }

    /// The name of a key the keyring has.
    fn accepts(&self, argument: &str) -> Result<()> {
        if !valid_key_name(argument) {
            let name = C::NAME;
            return Err(SqlError::new(
                Code::Api,
                format!(
                    "[EXTENSION] {name} names its key, {name}:NAME, of 1 to {MAX_KEY_NAME} letters, digits, _, - or ., not {argument:?}"
                ),
            ));
        }
        self.master(argument).map(|_| ())
    }

    /// With no key named it uses this sealer's ephemeral key, for data no
    /// other sealer reads (a spill area's files).
    fn encode(&self, context: u64, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        self.encrypt(context, EPHEMERAL, input, out)
    }

    fn encode_with(&self, context: u64, argument: &str, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        if !valid_key_name(argument) {
            return self.accepts(argument);
        }
        self.encrypt(context, argument, input, out)
    }

    fn decode(&self, context: u64, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let short = || corrupt(C::NAME, "it is too short");
        let Some((&VERSION, rest)) = input.split_first() else { return Err(corrupt(C::NAME, "it is of no version known")) };
        let (&length, rest) = rest.split_first().ok_or_else(short)?;
        let (name, rest) = rest.split_at_checked(usize::from(length)).ok_or_else(short)?;
        let named = |n: &&str| n.is_empty() || valid_key_name(n);
        let name = std::str::from_utf8(name).ok().filter(named).ok_or_else(|| corrupt(C::NAME, "it names no key"))?;
        let (salt, rest) = rest.split_first_chunk::<SALT>().ok_or_else(short)?;
        let (nonce, sealed) = rest.split_first_chunk::<NONCE_LEN>().ok_or_else(short)?;
        let key = self.subkey(name, *salt)?;
        let mut opened = sealed.to_vec();
        let plain = C::open(&key, *nonce, &aad(context, name), &mut opened)
            .map_err(|_| corrupt(C::NAME, "it fails its authentication: changed, moved, or of another key"))?;
        out.extend_from_slice(plain);
        Ok(())
    }
}
