//! The examples of the Operator's Guide's chapter of encryption, run as
//! printed.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::{Decimal, Value};
use turborel_aes::{AesGcm, ChaCha20Poly1305, HmacSha256, KeyDirectory, Keyring};

use super::Client;
use crate::common::Scratch;

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D26, D48. The examples of the
/// chapter of encryption run as printed, by S, the database's owner and
/// its schema's. The database is kept in a directory, made with the
/// encodings LZ4 and AES-256-GCM by MASTER and checksummed by
/// HMAC-SHA-256 keyed by MASTER. The keys MASTER and SPARE are in its key
/// directory. The sweep of `turborel-rekey` is paused, and the jobs run
/// only when asked, so what is behind once STORAGE.ENCODINGS changes stays
/// so. A table FILLED, written and checkpointed first, gives the data file
/// pages to be behind.
#[test]
fn the_encryption_examples_run_as_printed() {
    let scratch = Scratch::new("manual-encryption");
    let keys = scratch.path("keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("MASTER"), "07".repeat(32)).unwrap();
    std::fs::write(keys.join("SPARE"), "09".repeat(32)).unwrap();
    let keyring: Arc<dyn Keyring> = Arc::new(KeyDirectory::new(&keys));
    let db = Database::new();
    db.register_encoding(Box::new(turborel_lz4::Lz4)).unwrap();
    db.register_encoding(Box::new(AesGcm::new(Arc::clone(&keyring)))).unwrap();
    db.register_encoding(Box::new(ChaCha20Poly1305::new(Arc::clone(&keyring)))).unwrap();
    db.register_hash_function(Box::new(HmacSha256::new(Arc::clone(&keyring), "MASTER").unwrap())).unwrap();
    db.set_setting("STORAGE.ENCODINGS", &Value::Char("LZ4,AES-256-GCM:MASTER".into())).unwrap();
    db.set_setting("STORAGE.CHECKSUM", &Value::Char("HMAC-SHA-256".into())).unwrap();
    db.set_setting("STORAGE.REKEY_BYTES_PER_SECOND", &Value::Exact(Decimal::new(0, 0))).unwrap();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let _opened = db.open_files(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.create_user("S", b"x").unwrap();
    db.set_owner("S").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION S").unwrap();
    let mut s = Client::of(&db, "S");
    s.set_up("CREATE TABLE FILLED (K INTEGER, V VARCHAR(100)); INSERT INTO FILLED SELECT K, 'a row of text' FROM (VALUES 1, 2, 3, 4, 5, 6, 7, 8) AS A (K); COMMIT");
    db.checkpoint().unwrap();
    assert!(s.page("operator/07-encryption.md") > 0, "it shows its examples' output");
}
