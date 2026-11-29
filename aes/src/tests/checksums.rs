//! Unit tests of SHA-256, SHA-512 and HMAC-SHA-256. They cover the known
//! answers of FIPS 180-4's and RFC 4231's examples, the hash function contract (RULES.md
//! R-SAFE-3), keys refused (R-TEST-2), and a database's files checksummed
//! with each, reopened, changed and refused (R-TEST-1).

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::Code;
use turborel::hash::{HashFunction, MAX_DIGEST_BYTES};
use turborel::value::Value;

use super::chacha::bytes;
use std::collections::HashMap;

use super::held;
use crate::keyring::{KEY_BYTES, Keyring};
use crate::{HMAC_SHA256_ID, HmacSha256, SHA256_ID, SHA512_ID, Sha256, Sha512};

/// Bytes of a SHA-256 digest.
const SHA256_BYTES: usize = 32;

/// Verifies: [EXTENSION] RULES.md D26, D30 [FIPS 180-4]. SHA-256 gives the
/// digests of the standard's examples, "abc" and the 448-bit message, and
/// of the empty message; a digest of parts is that of their concatenation;
/// a byte changed changes it; its id 11, name and length fixed.
#[test]
fn sha_256_gives_the_known_answers() {
    let digest = |data: &[u8]| Sha256.hash(data).as_bytes().to_vec();
    assert_eq!(digest(b"abc"), bytes("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    assert_eq!(digest(long), bytes("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"));
    assert_eq!(digest(b""), bytes("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
    assert_eq!(Sha256.hash_parts(&[b"ab", b"", b"c"]).as_bytes(), digest(b"abc"));
    assert_ne!(digest(b"abd"), digest(b"abc"));
    assert_eq!((Sha256.id(), Sha256.name(), Sha256.digest_len()), (SHA256_ID, "SHA-256", SHA256_BYTES));
}

/// Verifies: [EXTENSION] RULES.md D26, D30 [FIPS 180-4]. SHA-512 gives the
/// digests of the standard's examples, "abc" and the 896-bit message, and
/// of the empty message, each of `MAX_DIGEST_BYTES`, the widest a digest
/// holds; a digest of parts is that of their concatenation; a byte changed
/// changes it; its id 13, name and length fixed.
#[test]
fn sha_512_gives_the_known_answers() {
    let digest = |data: &[u8]| Sha512.hash(data).as_bytes().to_vec();
    let abc =
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
    assert_eq!(digest(b"abc"), bytes(abc));
    let long = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
    let of_long =
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909";
    assert_eq!(digest(long), bytes(of_long));
    let empty =
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e";
    assert_eq!(digest(b""), bytes(empty));
    assert_eq!(Sha512.hash_parts(&[b"ab", b"", b"c"]).as_bytes(), digest(b"abc"));
    assert_ne!(digest(b"abd"), digest(b"abc"));
    assert_eq!((Sha512.id(), Sha512.name(), Sha512.digest_len()), (SHA512_ID, "SHA-512", MAX_DIGEST_BYTES));
}

/// Verifies: [EXTENSION] RULES.md D26, D30 [RFC 4231 §4.2, §4.3].
/// HMAC-SHA-256 keyed by the examples' keys gives their digests, of parts
/// as of their concatenation; another key gives another; its id 12, name
/// and length fixed.
#[test]
fn hmac_sha_256_gives_the_known_answers() {
    let first = HmacSha256::of_bytes(&[0x0b_u8; 20]);
    assert_eq!(first.hash(b"Hi There").as_bytes(), bytes("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"));
    let second = HmacSha256::of_bytes(b"Jefe");
    let digest = bytes("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    assert_eq!(second.hash(b"what do ya want for nothing?").as_bytes(), digest);
    assert_eq!(second.hash_parts(&[b"what do ya ", b"want for nothing?"]).as_bytes(), digest);
    assert_ne!(first.hash(b"what do ya want for nothing?").as_bytes(), digest, "another key");
    assert_eq!((second.id(), second.name(), second.digest_len()), (HMAC_SHA256_ID, "HMAC-SHA-256", SHA256_BYTES));
}

/// Verifies: [EXTENSION] RULES.md D26. HMAC-SHA-256 is keyed by a key of
/// its keyring, through HKDF. Each key its own digests, none of them the
/// HMAC of the key itself, the same for the same key; a key the keyring
/// lacks, or a name that is no key's, is refused (SQLCODE -910).
#[test]
fn hmac_sha_256_is_keyed_by_a_key_of_the_keyring() {
    let keys: Arc<dyn Keyring> = held();
    let (k, l) = (HmacSha256::new(Arc::clone(&keys), "K").unwrap(), HmacSha256::new(Arc::clone(&keys), "L").unwrap());
    assert_eq!(k.hash(b"page").as_bytes(), HmacSha256::new(Arc::clone(&keys), "K").unwrap().hash(b"page").as_bytes());
    assert_ne!(k.hash(b"page").as_bytes(), l.hash(b"page").as_bytes());
    assert_ne!(k.hash(b"page").as_bytes(), HmacSha256::of_bytes(&[1_u8; 32]).hash(b"page").as_bytes(), "derived, not the key");
    for name in ["M", "", "../K"] {
        assert_eq!(HmacSha256::new(Arc::clone(&keys), name).err().map(|e| e.code), Some(Code::Api), "{name:?}");
    }
    assert!(k.keyed() && k.key_name() == Some("K"), "keyed, by K");
    let by_l = k.keyed_by("L").unwrap();
    assert_eq!(by_l.hash(b"page").as_bytes(), l.hash(b"page").as_bytes(), "keyed again by L");
    assert_eq!(k.keyed_by("M").err().map(|e| e.code), Some(Code::Api));
    let bytes_only = HmacSha256::of_bytes(b"Jefe");
    assert!(bytes_only.key_name().is_none() && bytes_only.keyed_by("K").is_err(), "keyed by bytes names no key");
}

/// The database in `dir`, its files checksummed with `hash`, its
/// background work left to the test (JOBS.POLICY MANUAL), so no sweep
/// writes its files again under the key `hash` is keyed by.
fn checksummed(dir: &Path, hash: Box<dyn HashFunction>) -> turborel::error::Result<Database> {
    let db = Database::new();
    let name = hash.name();
    db.register_hash_function(hash)?;
    db.set_setting("STORAGE.CHECKSUM", &Value::Char(name.to_ascii_lowercase().into()))?;
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into()))?;
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, dir, &OpenOptions::default())?;
    Ok(db)
}

/// A database made in `dir`, its files checksummed with `hash`, holding a
/// row, closed.
fn made(dir: &Path, hash: Box<dyn HashFunction>) {
    let db = checksummed(dir, hash).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (S VARCHAR(20))").unwrap();
    let s = db.session("S");
    s.run("INSERT INTO T VALUES ('kept')").unwrap();
    s.commit().unwrap();
    drop(s);
    db.close().unwrap();
}

/// The row of the database in `dir`, opened checksummed with `hash`.
fn row(dir: &Path, hash: Box<dyn HashFunction>) -> String {
    let db = checksummed(dir, hash).unwrap();
    let s = db.session("S");
    let mut cursor = s.open_cursor("SELECT S FROM T").unwrap();
    let row = cursor.fetch().unwrap().unwrap()[0].to_string();
    drop((cursor, s));
    db.close().unwrap();
    row
}

/// The first file under `dir` of the block manager's format, whose header
/// is checksummed.
fn block_file(dir: &Path) -> std::path::PathBuf {
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if std::fs::read(&path).unwrap().starts_with(b"TBBLOCKS") {
                return path;
            }
        }
    }
    panic!("no block file under {}", dir.display());
}

/// Verifies: [EXTENSION] RULES.md D26, D30. A database created with
/// STORAGE.CHECKSUM naming SHA-256, SHA-512 (its digests of 64 bytes in
/// every header, block and page), or HMAC-SHA-256 keyed by K, reopens
/// with it, its rows read back; opened with HMAC-SHA-256 keyed by another
/// key of the keyring, it is read with the key its files name, kept; by a
/// keyring without that key, it is refused (SQLCODE -910) until the sweep
/// writes its files again under the other key (`Database::rekey`), and
/// read then; one whose file's header was changed, a reserved byte of it,
/// is refused (SQLCODE -916).
#[test]
fn a_database_is_checksummed_with_each_and_reopened() {
    let scratch = turborel_test_support::Scratch::new("crypto-checksums");
    let sha = scratch.path("sha");
    made(&sha, Box::new(Sha256));
    assert_eq!(row(&sha, Box::new(Sha256)), "kept");
    let wide = scratch.path("sha512");
    made(&wide, Box::new(Sha512));
    assert_eq!(row(&wide, Box::new(Sha512)), "kept");
    assert_eq!(checksummed(&wide, Box::new(Sha256)).err().map(|e| e.code), Some(Code::Api), "its hash function not given");

    let keys: Arc<dyn Keyring> = held();
    let keyed = |name: &str| -> Box<dyn HashFunction> { Box::new(HmacSha256::new(Arc::clone(&keys), name).unwrap()) };
    let hmac = scratch.path("hmac");
    made(&hmac, keyed("K"));
    assert_eq!(row(&hmac, keyed("K")), "kept");
    assert_eq!(row(&hmac, keyed("L")), "kept", "another key of the keyring: read with the key its files name");
    let only_l: Arc<dyn Keyring> = Arc::new(super::Held(HashMap::from([("L".to_owned(), [2_u8; KEY_BYTES])])));
    let without_k: Box<dyn HashFunction> = Box::new(HmacSha256::new(only_l, "L").unwrap());
    assert_eq!(checksummed(&hmac, without_k).err().map(|e| e.code), Some(Code::Api), "a keyring without the key");
    let sweeping = checksummed(&hmac, keyed("L")).unwrap();
    sweeping.rekey().unwrap();
    sweeping.close().unwrap();
    let l_alone: Arc<dyn Keyring> = Arc::new(super::Held(HashMap::from([("L".to_owned(), [2_u8; KEY_BYTES])])));
    assert_eq!(row(&hmac, Box::new(HmacSha256::new(l_alone, "L").unwrap())), "kept", "written again under L: K retired");

    let file = block_file(&hmac);
    let mut changed = std::fs::read(&file).unwrap();
    changed[10] ^= 1;
    std::fs::write(&file, changed).unwrap();
    assert_eq!(checksummed(&hmac, keyed("K")).err().map(|e| e.code), Some(Code::Corrupt), "a header changed");
}
