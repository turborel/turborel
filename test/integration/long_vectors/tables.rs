//! Long vectors in tables of other kinds (RULES.md D1608). A column store
//! table freezes them into its groups and reads them as a row store table
//! does. Temporary tables keep them. The embedding pipeline and generated
//! columns fill them.

use turborel::db::Session;

use super::{contents, database, expected, got, literal, text};

/// The dimensions of the column.
const DIMS: u32 = 768;
/// The rows written, past a column store's least group.
const ROWS: i64 = 2100;

/// Inserts rows `from..to` into `table`, row k of vector k.
fn insert(s: &Session, table: &str, (from, to): (i64, i64)) {
    for start in (from..to).step_by(100) {
        let values: Vec<String> =
            (start..to.min(start + 100)).map(|k| format!("({k}, '{}')", text(DIMS, u64::try_from(k).unwrap()))).collect();
        s.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
}

/// What `table` answers that its twin must answer alike.
fn answers(s: &Session, table: &str) -> Vec<String> {
    let mut found = got(s, &format!("SELECT COUNT(*), COUNT(V), MIN(K), MAX(K) FROM {table}"));
    found.extend(got(s, &format!("SELECT K, FROM_VECTOR(V) FROM {table} WHERE K IN (0, 7, 2047, 2048, 2099) ORDER BY K")));
    let nearest = format!("SELECT K FROM {table} ORDER BY L2_DISTANCE(V, {}) FETCH EXACT FIRST 5 ROWS ONLY", literal(DIMS, "FLOAT32", 7));
    found.extend(got(s, &nearest));
    found
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.3, R4.5, RULES.md D31,
/// D1608. A column store table of VECTOR(768, FLOAT32) freezes a group of
/// its rows, the vectors fetched from out of line into the group's chunks,
/// and answers counts, reads by key and an exact nearest search as a row
/// store table of the same rows does, before a vector of a frozen row is
/// updated and a frozen row deleted, and after.
///
/// Regression (RULES.md R-TEST-7). Its rows were refused with SQLCODE
/// -900.
#[test]
fn a_column_store_table_keeps_long_vectors_d1608() {
    let (db, a) = database();
    a.run(&format!("CREATE TABLE R (K INTEGER, V VECTOR({DIMS}, FLOAT32))")).unwrap();
    a.run(&format!("CREATE TABLE C (K INTEGER, V VECTOR({DIMS}, FLOAT32)) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048)"))
        .unwrap();
    for table in ["R", "C"] {
        insert(&a, table, (0, ROWS));
    }
    db.maintain().unwrap();
    let frozen = "SELECT SUM(ROW_COUNT) FROM INFORMATION_SCHEMA.COLUMN_STORAGE \
                  WHERE TABLE_NAME = 'C' AND COLUMN_NAME = 'V' AND ENCODING <> 'ROW'";
    assert_eq!(got(&a, frozen), ["2048"], "a group frozen");
    assert_eq!(answers(&a, "C"), answers(&a, "R"));
    for table in ["R", "C"] {
        a.run(&format!("UPDATE {table} SET V = '{}' WHERE K = 0", text(DIMS, 7))).unwrap();
        a.run(&format!("DELETE FROM {table} WHERE K = 7")).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    assert_eq!(answers(&a, "C"), answers(&a, "R"));
    assert_eq!(got(&a, "SELECT K, FROM_VECTOR(V) FROM C WHERE K = 0"), expected(DIMS, &[(0, 7)]));
}

/// Verifies: [EXTENSION] RULES.md D1608. A global
/// temporary table of VECTOR(768, FLOAT32) and a declared local one of
/// VECTOR(1536, FLOAT32) keep a session's long vectors, read back,
/// updated, deleted and searched as a table's are.
///
/// Regression (RULES.md R-TEST-7). Their rows were refused with SQLCODE
/// -900.
#[test]
fn temporary_tables_keep_long_vectors_d1608() {
    let (_db, a) = database();
    a.run(&format!("CREATE GLOBAL TEMPORARY TABLE G (K INTEGER, V VECTOR({DIMS}, FLOAT32)) ON COMMIT PRESERVE ROWS")).unwrap();
    a.run("DECLARE LOCAL TEMPORARY TABLE MODULE.D (K INTEGER, V VECTOR(1536, FLOAT32)) ON COMMIT PRESERVE ROWS").unwrap();
    for (table, dims) in [("G", DIMS), ("MODULE.D", 1536)] {
        for k in 1..=3_u64 {
            a.run(&format!("INSERT INTO {table} VALUES ({k}, '{}')", text(dims, k))).unwrap();
        }
        a.commit().unwrap();
        assert_eq!(contents(&a, table), expected(dims, &[(1, 1), (2, 2), (3, 3)]), "{table}");
        a.run(&format!("UPDATE {table} SET V = '{}' WHERE K = 1", text(dims, 10))).unwrap();
        a.run(&format!("DELETE FROM {table} WHERE K = 3")).unwrap();
        a.commit().unwrap();
        assert_eq!(contents(&a, table), expected(dims, &[(1, 10), (2, 2)]), "{table}");
        let nearest =
            format!("SELECT K FROM {table} ORDER BY L2_DISTANCE(V, {}) FETCH EXACT FIRST 1 ROWS ONLY", literal(dims, "FLOAT32", 10));
        assert_eq!(got(&a, &nearest), ["1"], "{table}");
    }
}

/// Verifies: [EXTENSION] vector design §12.4, §12.5, R12.5, R12.6, RULES.md
/// D1608. A model of HASH_DENSE of 768 dimensions fills a generated column
/// STORED as rows are written, one STORED ASYNC through the queue after
/// commit, and a pipeline's target from its source's chunks; each vector
/// kept is the one EMBED gives of its text.
///
/// Regression (RULES.md R-TEST-7). Each table's rows were refused with
/// SQLCODE -900.
#[test]
fn embeddings_fill_long_vectors_d1608() {
    let (db, a) = database();
    a.run(&format!("CREATE EMBEDDING MODEL M WITH (TYPE = 'HASH_DENSE', DIMENSIONS = {DIMS})")).unwrap();
    a.run(&format!(
        "CREATE TABLE E (ID INTEGER, BODY VARCHAR(100), V VECTOR({DIMS}, FLOAT32) GENERATED ALWAYS AS (EMBED('M', BODY)) STORED)"
    ))
    .unwrap();
    a.run(&format!(
        "CREATE TABLE Q (ID INTEGER, BODY VARCHAR(100), V VECTOR({DIMS}, FLOAT32) GENERATED ALWAYS AS (EMBED('M', BODY)) STORED ASYNC)"
    ))
    .unwrap();
    a.run("CREATE TABLE DOCS (ID INTEGER PRIMARY KEY, BODY VARCHAR(200))").unwrap();
    a.run(&format!("CREATE TABLE CHUNKS (DOC INTEGER, N INTEGER, T VARCHAR(200), V VECTOR({DIMS}, FLOAT32), VERSION VARCHAR(300))"))
        .unwrap();
    a.run("CREATE VECTOR PIPELINE P SOURCE DOCS (ID, BODY) CHUNK BY WORDS MAX 2 EMBED USING M TARGET CHUNKS (DOC, N, T, V, VERSION)")
        .unwrap();
    for table in ["E", "Q", "DOCS"] {
        a.run(&format!("INSERT INTO {table} (ID, BODY) VALUES (1, 'one two three'), (2, 'four five'), (3, 'six')")).unwrap();
    }
    a.run("UPDATE E SET BODY = 'seven eight' WHERE ID = 2").unwrap();
    a.commit().unwrap();
    db.run_due().unwrap();
    let same = |table: &str, text: &str| {
        let all = format!("SELECT COUNT(*), COUNT(V) FROM {table}");
        let found = format!("SELECT COUNT(*) FROM {table} WHERE L2_DISTANCE(V, EMBED('M', {text})) = 0");
        (got(&a, &all), got(&a, &found))
    };
    assert_eq!(same("E", "BODY"), (vec!["3,3".to_owned()], vec!["3".to_owned()]));
    assert_eq!(same("Q", "BODY"), (vec!["3,3".to_owned()], vec!["3".to_owned()]));
    assert_eq!(same("CHUNKS", "T"), (vec!["4,4".to_owned()], vec!["4".to_owned()]));
}
