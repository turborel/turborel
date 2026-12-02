//! Every vector index kind over a column of long vectors (RULES.md D1608).
//! An index is built of rows already there and kept as rows are inserted,
//! updated and deleted after. Its nearest rows, each candidate re-ranked by
//! the exact distance of the vector fetched from out of line, are an exact
//! scan's.

use turborel::db::Session;
use turborel::hash::xxhash::xxh3_64_words;
use turborel::params::Params;

use super::{database, got, literal, text};

/// The dimensions of the column.
const DIMS: u32 = 768;
/// The rows the index is built of, then the rows inserted after.
const BUILT: u64 = 48;
const ADDED: u64 = 16;
/// The rows a search asks for, and the queries asked.
const K: usize = 5;
const QUERIES: u64 = 4;

/// Each index made over T (K, V VECTOR(768, FLOAT32)): its method and
/// options, searching every vector, of full vectors or of codes.
const INDEXES: [(&str, &str); 6] = [
    ("hnsw", "HNSW.METRIC = EUCLIDEAN, HNSW.EF_SEARCH = 200"),
    ("diskann", "DISKANN.METRIC = EUCLIDEAN, DISKANN.SEARCH_LIST = 200"),
    ("ivf", "IVF.METRIC = EUCLIDEAN, IVF.LISTS = 4, IVF.PROBES = 4"),
    ("hnsw", "HNSW.METRIC = EUCLIDEAN, HNSW.EF_SEARCH = 200, HNSW.QUANTIZER = SQ8, HNSW.TRAIN_AT = 16, HNSW.RERANK = ON"),
    (
        "diskann",
        "DISKANN.METRIC = EUCLIDEAN, DISKANN.SEARCH_LIST = 200, DISKANN.QUANTIZER = PQ, DISKANN.PQ_BYTES = 16, DISKANN.TRAIN_AT = 16",
    ),
    ("ivf", "IVF.METRIC = EUCLIDEAN, IVF.LISTS = 4, IVF.PROBES = 4, IVF.QUANTIZER = SQ8, IVF.RERANK = ON"),
];

/// Inserts the rows `from..to` of T, row k of vector k.
fn insert(s: &Session, (from, to): (u64, u64)) {
    for k in from..to {
        s.run(&format!("INSERT INTO T VALUES ({k}, '{}')", text(DIMS, k))).unwrap();
    }
    s.commit().unwrap();
}

/// The `K` rows of T nearest query `n`, `fetch` APPROX or EXACT.
fn nearest(n: u64, fetch: &str) -> String {
    format!("SELECT K FROM T ORDER BY L2_DISTANCE(V, {}) FETCH {fetch} FIRST {K} ROWS ONLY", literal(DIMS, "FLOAT32", 1000 + n))
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.3, §13 R13.1, RULES.md
/// D94, D1608. An index of each method, HNSW, DiskANN and IVF, of full
/// vectors and of codes, over VECTOR(768, FLOAT32), is built of the rows
/// there and kept as rows are inserted, one updated and one deleted. FETCH
/// APPROX reads it, as its plan shows, and gives the rows FETCH EXACT
/// gives, for every query.
///
/// Regression (RULES.md R-TEST-7). The table's rows were refused with
/// SQLCODE -900, so no index could be made.
#[test]
fn every_dense_index_over_long_vectors_answers_as_an_exact_scan_d1608() {
    for (method, options) in INDEXES {
        let (_db, s) = database();
        s.run(&format!("CREATE TABLE T (K INTEGER, V VECTOR({DIMS}, FLOAT32))")).unwrap();
        insert(&s, (0, BUILT));
        s.run(&format!("CREATE INDEX T_V ON T (V) USING {method} WITH ({options})")).unwrap();
        s.commit().unwrap();
        insert(&s, (BUILT, BUILT + ADDED));
        s.run(&format!("UPDATE T SET V = '{}' WHERE K = 3", text(DIMS, 1000))).unwrap();
        s.run("DELETE FROM T WHERE K = 5").unwrap();
        s.commit().unwrap();
        let shown = s.physical_plan(&nearest(0, "APPROX"), &Params::new()).unwrap();
        assert!(shown.contains("NearestScan") && shown.contains("T_V"), "{method} ({options}): {shown}");
        for n in 0..QUERIES {
            let exact = got(&s, &nearest(n, "EXACT"));
            assert_eq!(exact.len(), K);
            assert_eq!(got(&s, &nearest(n, "APPROX")), exact, "{method} ({options}), query {n}");
        }
        assert_eq!(got(&s, &nearest(0, "APPROX")).first().map(String::as_str), Some("3"), "{method}: the row updated to the query");
    }
}

/// The sparse vector of row `k` as a literal, 400 weights of 30,000
/// dimensions, every 75th, so each row's dot product with another's is its
/// own.
fn sparse(k: u64) -> String {
    let dims: Vec<String> = (0..400_u64).map(|i| (i * 75).to_string()).collect();
    let weights: Vec<String> = (0..400_u64).map(|i| (xxh3_64_words(&[k, i], 0) % 97 + 1).to_string()).collect();
    format!("TO_VECTOR('[30000,[{}],[{}]]', 30000, 'FLOAT32', 'SPARSE')", dims.join(","), weights.join(","))
}

/// Verifies: [EXTENSION] vector_standard §10.3, §13 R13.1, RULES.md
/// D1608. The inverted index of a SPARSE column of 400 weights a row, each
/// value out of line, in a table whose rows also hold VECTOR(768,
/// FLOAT32), is built, kept as rows change, and read by FETCH APPROX of a
/// DOT distance, giving the rows FETCH EXACT gives.
///
/// Regression (RULES.md R-TEST-7). The table's rows were refused with
/// SQLCODE -900, its dense vector placed in the record's fixed part.
#[test]
fn a_sparse_index_beside_long_vectors_answers_as_an_exact_scan_d1608() {
    let (_db, s) = database();
    s.run(&format!("CREATE TABLE T (K INTEGER, V VECTOR({DIMS}, FLOAT32), SV VECTOR(30000, FLOAT32, SPARSE))")).unwrap();
    for k in 0..40_u64 {
        s.run(&format!("INSERT INTO T VALUES ({k}, '{}', {})", text(DIMS, k), sparse(k))).unwrap();
    }
    s.commit().unwrap();
    s.run("CREATE INDEX T_SV ON T (SV) USING SPARSE").unwrap();
    s.commit().unwrap();
    s.run(&format!("INSERT INTO T VALUES (40, '{}', {})", text(DIMS, 40), sparse(3))).unwrap();
    s.run("DELETE FROM T WHERE K = 7").unwrap();
    s.commit().unwrap();
    let query =
        |fetch: &str| format!("SELECT K FROM T ORDER BY VECTOR_DISTANCE(SV, {}, 'DOT') FETCH {fetch} FIRST {K} ROWS ONLY", sparse(3));
    let shown = s.physical_plan(&query("APPROX"), &Params::new()).unwrap();
    assert!(shown.contains("T_SV"), "{shown}");
    assert_eq!(got(&s, &query("APPROX")), got(&s, &query("EXACT")));
}
