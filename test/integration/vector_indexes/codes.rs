//! Vector indexes measuring their codes by the codebook's own measure of a
//! query's codes, decoding none of them (RULES.md D2790), and the recall
//! each built-in quantizer keeps with each method (vector_standard §7.2,
//! R7.1). The table is S.T (ID INTEGER, V VECTOR(64, FLOAT32)) of
//! clustered vectors, wider than the fixture's so codes of a bit a
//! dimension have bits enough to rank by.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use turborel::db::{Database, Session};
use turborel::error::Result;
use turborel::vector::metric::VectorMetric;
use turborel::vector::quantizer::{BQ, CodeDistance, Codebook, PQ, Quantizer, SQ8, built_in_quantizers, quantizer_named};

use super::fixture::{METHODS, plan, register, unit};
use crate::common::rows;

/// The dimensions of T's vectors.
const DIMS: u64 = 64;
/// The rows of T, enough for each method to train its codes as its
/// index is made.
const ROWS: u64 = 1_000;
/// The rows an HNSW or DiskANN index trains its codes at, below T's
/// rows.
const TRAIN_AT: u64 = 500;
/// The rows asked of a nearest query.
const K: usize = 10;
/// The query vectors a search or a recall is measured over.
const QUERIES: u64 = 20;
/// The built-in quantizers.
const QUANTIZERS: [&str; 3] = [SQ8, PQ, BQ];

/// The vector of row `id`, about one of 16 centres that its spread
/// overlaps, so codes rank some rows otherwise than their vectors.
fn vector_of(id: u64) -> Vec<f64> {
    let centre = id % 16;
    (0..DIMS).map(|d| ((unit(centre * 131 + d) * 4.0 + unit(id * 977 + d) * 4.0) * 100.0).round() / 100.0).collect()
}

/// `v` as a SQL literal of T's column.
fn literal(v: &[f64]) -> String {
    let parts: Vec<String> = v.iter().map(|x| format!("{x}")).collect();
    format!("TO_VECTOR('[{}]', {DIMS}, 'FLOAT32')", parts.join(","))
}

/// A database in memory holding T of `ROWS` rows.
fn database() -> Database {
    let db = Database::new();
    register(&db);
    db.schema(&format!("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (ID INTEGER, V VECTOR({DIMS}, FLOAT32))")).unwrap();
    let s = db.session("S");
    for start in (0..ROWS).step_by(250) {
        let values: Vec<String> = (start..ROWS.min(start + 250)).map(|i| format!("({i}, {})", literal(&vector_of(i)))).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(","))).unwrap();
    }
    s.commit().unwrap();
    db
}

/// CREATE INDEX of `method` on T(V) of EUCLIDEAN keeping codes of
/// `quantizer`, re-ranking as `rerank` says.
fn create(method: &str, quantizer: &str, rerank: &str) -> String {
    let group = method.to_ascii_uppercase();
    let train = if method == "ivf" { String::new() } else { format!(", {group}.TRAIN_AT = {TRAIN_AT}") };
    format!(
        "CREATE INDEX T_V ON T (V) USING {method} WITH ({group}.METRIC = EUCLIDEAN, {group}.QUANTIZER = {quantizer}, \
         {group}.RERANK = {rerank}{train})"
    )
}

/// The query for the `K` rows nearest query vector `n`, as `fetch` asks
/// (APPROX, EXACT).
fn query(n: u64, fetch: &str) -> String {
    let q = literal(&vector_of(n * 7_919 + 1_000_003));
    format!("SELECT ID FROM T ORDER BY L2_DISTANCE(V, {q}) FETCH {fetch} FIRST {K} ROWS ONLY")
}

/// The `K` rows nearest query vector `n`, as `fetch` asks.
fn nearest(s: &Session, n: u64, fetch: &str) -> Vec<String> {
    rows(s, &query(n, fetch)).unwrap()
}

/// Makes T's index of `method`, has maintenance train its codes, and
/// asks that it serve the approximate query.
fn made(db: &Database, s: &Session, (method, quantizer, rerank): (&str, &str, &str)) {
    s.run(&create(method, quantizer, rerank)).unwrap();
    s.commit().unwrap();
    db.maintain().unwrap();
    let shown = plan(s, &query(0, "APPROX"));
    assert!(shown.contains("NearestScan"), "{method} {quantizer}: {shown}");
}

/// The share of the exact `K` nearest rows the approximate search finds,
/// over `QUERIES` queries.
fn recall(s: &Session) -> f64 {
    let (mut found, mut asked) = (0_usize, 0_usize);
    for n in 0..QUERIES {
        let exact = nearest(s, n, "EXACT");
        let approx = nearest(s, n, "APPROX");
        asked += exact.len();
        found += approx.iter().filter(|r| exact.contains(r)).count();
    }
    f64::from(u32::try_from(found).unwrap()) / f64::from(u32::try_from(asked.max(1)).unwrap())
}

/// What the counted codebooks were asked.
#[derive(Default)]
struct Asked {
    /// Codes decoded.
    decodes: AtomicUsize,
    /// Measures of a query's codes made.
    tables: AtomicUsize,
}

/// A built-in quantizer under the name COUNTED_ and its own, whose
/// codebooks count what they are asked.
struct Counted {
    name: String,
    inner: Arc<dyn Quantizer>,
    asked: Arc<Asked>,
}

impl Counted {
    /// The built-in quantizer `name`, counted in `asked`.
    fn new(name: &str, asked: &Arc<Asked>) -> Counted {
        let inner = quantizer_named(&built_in_quantizers(), name).unwrap();
        Counted { name: format!("COUNTED_{name}"), inner, asked: Arc::clone(asked) }
    }

    /// `book`, counted.
    fn counted(&self, book: Box<dyn Codebook>) -> Box<dyn Codebook> {
        Box::new(CountedBook { book, asked: Arc::clone(&self.asked) })
    }
}

impl Quantizer for Counted {
    fn name(&self) -> &str {
        &self.name
    }
    fn train(
        &self,
        sample: &mut dyn Iterator<Item = Result<Vec<f32>>>,
        dims: u32,
        code_bytes: usize,
        seed: u64,
    ) -> Result<Box<dyn Codebook>> {
        Ok(self.counted(self.inner.train(sample, dims, code_bytes, seed)?))
    }
    fn read(&self, bytes: &[u8]) -> Result<Box<dyn Codebook>> {
        Ok(self.counted(self.inner.read(bytes)?))
    }
}

/// A codebook that counts the codes it decodes and the measures it makes.
struct CountedBook {
    book: Box<dyn Codebook>,
    asked: Arc<Asked>,
}

impl Codebook for CountedBook {
    fn code_bytes(&self) -> usize {
        self.book.code_bytes()
    }
    fn dims(&self) -> u32 {
        self.book.dims()
    }
    fn encode(&self, v: &[f32], out: &mut [u8]) {
        self.book.encode(v, out);
    }
    fn decode(&self, code: &[u8], out: &mut Vec<f32>) {
        self.asked.decodes.fetch_add(1, Relaxed);
        self.book.decode(code, out);
    }
    fn table<'a>(&'a self, query: &[f32], metric: &'a dyn VectorMetric) -> Box<dyn CodeDistance + 'a> {
        self.asked.tables.fetch_add(1, Relaxed);
        self.book.table(query, metric)
    }
    fn write(&self, out: &mut Vec<u8>) {
        self.book.write(out);
    }
}

/// Verifies: [DESIGN] RULES.md D2790. A search of an index of each method
/// keeping codes of a database quantizer measures them by the codebook's
/// own measure of the query's codes, made at least once a search, and
/// decodes none of them. Before the fix HNSW and IVF decoded every code
/// they reached and measured the vector, and this failed (R-TEST-7).
#[test]
fn searches_measure_codes_without_decoding_them_d2790() {
    let db = database();
    let asked = Arc::new(Asked::default());
    for quantizer in QUANTIZERS {
        db.register_quantizer(Box::new(Counted::new(quantizer, &asked))).unwrap();
    }
    let s = db.session("S");
    for method in METHODS {
        for quantizer in QUANTIZERS {
            made(&db, &s, (method, &format!("COUNTED_{quantizer}"), "ON"));
            asked.decodes.store(0, Relaxed);
            asked.tables.store(0, Relaxed);
            for n in 0..QUERIES {
                assert_eq!(nearest(&s, n, "APPROX").len(), K, "{method} {quantizer}");
            }
            let (decodes, tables) = (asked.decodes.load(Relaxed), asked.tables.load(Relaxed));
            assert_eq!(decodes, 0, "{method} {quantizer}: {decodes} codes decoded in {QUERIES} searches");
            assert!(tables >= QUERIES as usize, "{method} {quantizer}: {tables} measures of codes in {QUERIES} searches");
            s.commit().unwrap();
            s.run("DROP INDEX T_V").unwrap();
            s.commit().unwrap();
        }
    }
}

/// The recall each method found with each built-in quantizer, re-ranked
/// and not, when its searches decoded every code, measured on the code
/// this test was written against. A search by codes keeps at least it.
/// IVF's are those decoding found once its training held the test's query
/// entries out, as D1580's calibration does.
const RECALLS_DECODING: [(&str, &str, &str, f64); 18] = [
    ("diskann", SQ8, "ON", 1.0),
    ("diskann", SQ8, "OFF", 1.0),
    ("diskann", PQ, "ON", 1.0),
    ("diskann", PQ, "OFF", 1.0),
    ("diskann", BQ, "ON", 0.97),
    ("diskann", BQ, "OFF", 0.97),
    ("hnsw", SQ8, "ON", 1.0),
    ("hnsw", SQ8, "OFF", 0.995),
    ("hnsw", PQ, "ON", 1.0),
    ("hnsw", PQ, "OFF", 0.75),
    ("hnsw", BQ, "ON", 0.93),
    ("hnsw", BQ, "OFF", 0.44),
    ("ivf", SQ8, "ON", 0.975),
    ("ivf", SQ8, "OFF", 0.945),
    ("ivf", PQ, "ON", 0.99),
    ("ivf", PQ, "OFF", 0.735),
    ("ivf", BQ, "ON", 0.925),
    ("ivf", BQ, "OFF", 0.435),
];

/// Verifies: [EXTENSION] vector_standard §7.2, R7.1, [DESIGN] RULES.md
/// D2790. An index of each method keeping codes of each built-in
/// quantizer finds, over the queries, at least the share of the exact ten
/// nearest rows it found when its searches decoded every code, re-ranked
/// or not.
#[test]
fn each_quantizer_keeps_its_recall_with_each_method_7_1() {
    let db = database();
    let s = db.session("S");
    let mut fell = Vec::new();
    for (method, quantizer, rerank, before) in RECALLS_DECODING {
        made(&db, &s, (method, quantizer, rerank));
        let found = recall(&s);
        if found < before - 1e-9 {
            fell.push(format!("{method} {quantizer} RERANK {rerank}: {found:.3}, {before:.3} decoding"));
        }
        s.commit().unwrap();
        s.run("DROP INDEX T_V").unwrap();
        s.commit().unwrap();
    }
    assert!(fell.is_empty(), "recall fell\n{}", fell.join("\n"));
}
