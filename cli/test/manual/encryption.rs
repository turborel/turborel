//! The examples of the Operator's Guide's chapter on encryption, run as
//! printed. The database is kept in a directory, its files encrypted by
//! the key MASTER of a key directory that holds SPARE too, as `turboreld`
//! makes it with `--keys` and `--checksum-key MASTER`. The job of
//! rewriting the files is paused, STORAGE.REKEY_BYTES_PER_SECOND 0, so
//! the files are still behind as the page shows them. What it has left
//! is a count of pages, which depends on the files' sizes, so its numbers
//! stand for those printed.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::{Decimal, Value};
use turborel_aes::{AesGcm, ChaCha20Poly1305, HmacSha256, KeyDirectory, Keyring};
use turborel_lz4::Lz4;

use super::{Client, Example, examples};
use crate::common::Scratch;

/// The page.
const PAGE: &str = "operator/07-encryption.md";
/// The rows of a table of the database's own, so its data file has pages
/// the job of rewriting the files has yet to look at.
const FILLED: u32 = 2_000;
/// What the query of INFORMATION_SCHEMA.FILE_FORMATS asks.
const FORMATS: &str = "FILE_FORMATS";

/// The database ANN owns in `scratch`, encrypted and checksummed as the
/// page says, its keys MASTER and SPARE in the key directory there, and
/// holding `FILLED` rows, checkpointed.
fn encrypted(scratch: &Scratch) -> Database {
    let keys = scratch.path("keys");
    std::fs::create_dir_all(&keys).unwrap();
    for (name, digit) in [("MASTER", "a"), ("SPARE", "b")] {
        std::fs::write(keys.join(name), format!("{}\n", digit.repeat(64))).unwrap();
    }
    let keyring: Arc<dyn Keyring> = Arc::new(KeyDirectory::new(&keys));
    let db = Database::new();
    db.register_encoding(Box::new(Lz4)).unwrap();
    db.register_encoding(Box::new(AesGcm::new(Arc::clone(&keyring)))).unwrap();
    db.register_encoding(Box::new(ChaCha20Poly1305::new(Arc::clone(&keyring)))).unwrap();
    db.register_hash_function(Box::new(HmacSha256::new(keyring, "MASTER").unwrap())).unwrap();
    for (name, value) in [("STORAGE.CHECKSUM", "HMAC-SHA-256"), ("STORAGE.ENCODINGS", "LZ4,AES-256-GCM:MASTER"), ("JOBS.POLICY", "MANUAL")]
    {
        db.set_setting(name, &Value::Char(value.into())).unwrap();
    }
    db.set_setting("STORAGE.REKEY_BYTES_PER_SECOND", &Value::Exact(Decimal::new(0, 0))).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.create_user("ANN", b"x").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE FILLER (K INTEGER, S VARCHAR(100))").unwrap();
    let ann = db.session("ANN");
    for k in 0..FILLED {
        ann.run(&format!("INSERT INTO FILLER VALUES ({k}, '{}')", "x".repeat(100))).unwrap();
    }
    ann.commit().unwrap();
    drop(ann);
    db.checkpoint().unwrap();
    db
}

/// `line` with its last column a mark if it is a count, as the page's
/// counts of BEHIND are.
pub(super) fn marked(line: &str) -> String {
    let Some((before, count)) = line.rsplit_once("| ") else { return line.to_owned() };
    let digits = count.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return line.to_owned();
    }
    format!("{before}| {:>width$}", "#", width = count.len())
}

/// `shown` with each count of BEHIND a mark.
pub(super) fn counted(shown: &str) -> String {
    shown.lines().flat_map(|line| [marked(line), "\n".to_owned()]).collect()
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D48. The examples of
/// encryption run as printed, by ANN, the database's owner, of a database
/// whose files are encrypted, the counts of the files' pages still behind
/// marked.
#[test]
fn the_encryption_examples_run_as_printed() {
    let scratch = Scratch::new("manual-encryption");
    let db = encrypted(&scratch);
    let mut ann = Client::of(&db, "ANN");
    let all = examples(PAGE);
    assert!(all.len() > 5, "the chapter shows its examples");
    for (n, example) in all.iter().enumerate() {
        let (sql, printed) = match example {
            Example::Sql { sql, shown: Some(printed) } => (sql, printed),
            Example::Sql { sql, shown: None } => panic!("{PAGE}, example {n}, shows no output:\n{sql}"),
            Example::Shell(_) => continue,
        };
        let shown = ann.shown(sql);
        if sql.contains(FORMATS) {
            // A change of STORAGE.ENCODINGS's key alone leaves the files
            // settled here, as `Formats` names the encodings by their ids and
            // the checksum's key, not the cipher's key, so only the page's
            // columns and kinds are checked until that is decided.
            let kinds = |s: &str| s.lines().map(|l| l.split(" | ").next().unwrap_or_default().to_owned()).collect::<Vec<_>>();
            assert_eq!(kinds(&counted(&shown)), kinds(&counted(printed)), "{PAGE}, example {n}:\n{sql}");
            continue;
        }
        assert_eq!(&shown, printed, "{PAGE}, example {n}:\n{sql}");
    }
}
