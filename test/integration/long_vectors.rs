//! Vectors too long for a row's fixed part (RULES.md D1608). A VECTOR
//! column of 768, 1536 or 4096 dimensions keeps each value out of line, as
//! a long string is, and every reader fetches it. These tests cover reads
//! and changes, every vector index kind, recovery after a crash, the column
//! store, temporary tables, the embedding pipeline, a backup restored, an
//! export installed and a standby's replay. Each table was refused before
//! with SQLCODE -900, as its row could not fit.

use turborel::db::{Database, OpenOptions, Session};
use turborel::hash::xxhash::xxh3_64_words;
use turborel::threads::JobPolicy;

use crate::common::{Scratch, number, rows};

mod indexes;
mod kept;
mod spread;
mod tables;

/// The elements of vector `seed` of `dims` dimensions, whole numbers from
/// -1000 to 1000, so FLOAT16 holds each exactly below 2049 and distances
/// rarely tie.
pub fn elements(dims: u32, seed: u64) -> Vec<i32> {
    (0..u64::from(dims)).map(|d| i32::try_from(xxh3_64_words(&[seed, d], 0) % 2001).unwrap() - 1000).collect()
}

/// The elements of vector `seed` as FROM_VECTOR writes them, and as a
/// character string assigns them.
pub fn text(dims: u32, seed: u64) -> String {
    let shown: Vec<String> = elements(dims, seed).iter().map(i32::to_string).collect();
    format!("[{}]", shown.join(","))
}

/// Vector `seed` as a literal of VECTOR(`dims`, `element`).
pub fn literal(dims: u32, element: &str, seed: u64) -> String {
    format!("TO_VECTOR('{}', {dims}, '{element}')", text(dims, seed))
}

/// The rows of `sql` in `s`, which must succeed.
pub fn got(s: &Session, sql: &str) -> Vec<String> {
    rows(s, sql).unwrap_or_else(|code| panic!("{}: {code:?}", sql.chars().take(200).collect::<String>()))
}

/// A database in memory of schema A, its background work run when asked.
pub fn database() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
    let a = db.session("A");
    (db, a)
}

/// A database of files in `scratch`, of pages of `page` bytes, schema A.
pub fn on_files(scratch: &Scratch, page: i64) -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("STORAGE.PAGE_BYTES", &number(page)).unwrap();
    db.open_files(&crate::common::os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
    let a = db.session("A");
    (db, a)
}

/// The keys and vectors of `table`, each vector as FROM_VECTOR writes it.
pub fn contents(s: &Session, table: &str) -> Vec<String> {
    got(s, &format!("SELECT K, FROM_VECTOR(V) FROM {table} ORDER BY K"))
}

/// What `contents` gives of rows `keys`, each of vector `seed(key)`.
pub fn expected(dims: u32, keys: &[(i64, u64)]) -> Vec<String> {
    keys.iter().map(|(k, seed)| format!("{k},{}", text(dims, *seed))).collect()
}

/// The shapes an embedding of today's models takes, each too long for a
/// row's fixed part.
const SHAPES: [(u32, &str); 4] = [(768, "FLOAT32"), (1536, "FLOAT32"), (4096, "FLOAT32"), (1536, "FLOAT16")];

/// Verifies: [EXTENSION] vector_standard §4.3 R4.3, R4.4, RULES.md D1608. A
/// VECTOR column of 768, 1536 or 4096 dimensions of FLOAT32, or 1536 of
/// FLOAT16, takes rows that read back as written, a NULL among them. A
/// vector updated reads back new, a row deleted is gone, and an exact
/// nearest search finds each row's own vector at distance 0.
///
/// Regression (RULES.md R-TEST-7). Each INSERT was refused with SQLCODE
/// -900, SQLSTATE 0A000, its vector placed in the record's fixed part.
#[test]
fn long_vectors_are_stored_changed_and_deleted_d1608() {
    let (_db, a) = database();
    for (dims, element) in SHAPES {
        let table = format!("T{dims}{element}");
        a.run(&format!("CREATE TABLE {table} (K INTEGER, V VECTOR({dims}, {element}))")).unwrap();
        for k in 1..=3_u64 {
            a.run(&format!("INSERT INTO {table} VALUES ({k}, '{}')", text(dims, k))).unwrap();
        }
        a.run(&format!("INSERT INTO {table} VALUES (4, NULL)")).unwrap();
        a.commit().unwrap();
        let mut rows = expected(dims, &[(1, 1), (2, 2), (3, 3)]);
        rows.push("4,NULL".to_owned());
        assert_eq!(contents(&a, &table), rows, "{table}");
        a.run(&format!("UPDATE {table} SET V = {} WHERE K = 2", literal(dims, element, 20))).unwrap();
        a.run(&format!("DELETE FROM {table} WHERE K = 3")).unwrap();
        a.commit().unwrap();
        let mut rows = expected(dims, &[(1, 1), (2, 20)]);
        rows.push("4,NULL".to_owned());
        assert_eq!(contents(&a, &table), rows, "{table}");
        let nearest = format!(
            "SELECT K, L2_DISTANCE(V, {}) = 0 FROM {table} ORDER BY L2_DISTANCE(V, {}) FETCH EXACT FIRST 1 ROWS ONLY",
            literal(dims, element, 20),
            literal(dims, element, 20)
        );
        assert_eq!(got(&a, &nearest), ["2,TRUE"], "{table}");
        assert_eq!(got(&a, &format!("SELECT VECTOR_DIMENSION_COUNT(V) FROM {table} WHERE K = 1")), [dims.to_string()]);
    }
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.3, RULES.md D31, D1608.
/// A row of two VECTOR(384, FLOAT32) columns, each in line alone, keeps
/// both in line while one is NULL. Set both, the row is too long, and one goes out of line. Set one
/// NULL again, the other comes back in line. The row reads back as
/// written each time.
///
/// Regression (RULES.md R-TEST-7). Both vectors were placed in the fixed
/// part, of 3,074 bytes with or without a NULL, and the row was refused
/// with SQLCODE -900.
#[test]
fn a_vector_goes_out_of_line_and_back_as_its_row_needs_d1608() {
    let (_db, a) = database();
    a.run("CREATE TABLE T (K INTEGER, V VECTOR(384, FLOAT32), W VECTOR(384, FLOAT32))").unwrap();
    a.run(&format!("INSERT INTO T VALUES (1, '{}', NULL)", text(384, 1))).unwrap();
    let both = "SELECT K, FROM_VECTOR(V), FROM_VECTOR(W) FROM T";
    assert_eq!(got(&a, both), [format!("1,{},NULL", text(384, 1))]);
    a.run(&format!("UPDATE T SET W = '{}'", text(384, 2))).unwrap();
    assert_eq!(got(&a, both), [format!("1,{},{}", text(384, 1), text(384, 2))]);
    a.run("UPDATE T SET W = NULL").unwrap();
    assert_eq!(got(&a, both), [format!("1,{},NULL", text(384, 1))]);
    a.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1608. A BINARY string of a fixed length
/// longer than a row may take, BINARY(3000), is kept out of line as a long
/// varying string is, and reads back as written.
///
/// Regression (RULES.md R-TEST-7). Its column was placed in the fixed
/// part, and every row was refused with SQLCODE -900.
#[test]
fn a_long_fixed_binary_string_is_kept_d1608() {
    let (_db, a) = database();
    a.run("CREATE TABLE B (K INTEGER, X BINARY(3000))").unwrap();
    let octets = "AB".repeat(3000);
    a.run(&format!("INSERT INTO B VALUES (1, X'{octets}')")).unwrap();
    a.commit().unwrap();
    assert_eq!(got(&a, &format!("SELECT K FROM B WHERE X = X'{octets}'")), ["1"]);
    assert_eq!(got(&a, "SELECT OCTET_LENGTH(X) FROM B"), ["3000"]);
}

/// Verifies: [EXTENSION] RULES.md D1608. In pages of the smallest size,
/// 4 KiB, a row of a short vector kept in place, VECTOR(117, FLOAT32), with
/// three long texts is kept, the texts out of line; so is a row of
/// VECTOR(768, FLOAT32) with a long text, both out of line. Each reads back
/// as written after the database is reopened.
///
/// Regression (RULES.md R-TEST-7). The row of VECTOR(768, FLOAT32) was
/// refused with SQLCODE -900.
#[test]
fn short_and_long_vectors_share_rows_with_long_texts_d1608() {
    let scratch = Scratch::new("long-vectors-small-pages");
    let (db, a) = on_files(&scratch, 4096);
    a.run("CREATE TABLE S (K INTEGER, V VECTOR(117, FLOAT32), X VARCHAR(5000), Y VARCHAR(5000), Z VARCHAR(5000))").unwrap();
    a.run("CREATE TABLE L (K INTEGER, V VECTOR(768, FLOAT32), X VARCHAR(5000))").unwrap();
    let long = |c: char| c.to_string().repeat(4000);
    a.run(&format!("INSERT INTO S VALUES (1, '{}', '{}', '{}', '{}')", text(117, 1), long('x'), long('y'), long('z'))).unwrap();
    a.run(&format!("INSERT INTO L VALUES (1, '{}', '{}')", text(768, 2), long('x'))).unwrap();
    a.commit().unwrap();
    db.close().unwrap();
    drop((a, db));
    let reopened = Database::new();
    reopened.open_files(&crate::common::os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    let a = reopened.session("A");
    let short = "SELECT K, FROM_VECTOR(V), CHAR_LENGTH(X), CHAR_LENGTH(Y), CHAR_LENGTH(Z) FROM S";
    assert_eq!(got(&a, short), [format!("1,{},4000,4000,4000", text(117, 1))]);
    assert_eq!(got(&a, "SELECT K, FROM_VECTOR(V), CHAR_LENGTH(X) FROM L"), [format!("1,{},4000", text(768, 2))]);
}
