//! Tests of the vector index methods through `Index`, apart from SQL. They
//! check counted entries, nulls, rows once each, filters, radii, a refused
//! budget and locators, of each of the three methods.

use std::sync::Arc;

use super::Column;
use super::index::located;
use crate::error::{Code, Result};
use crate::index::{
    Approximation, DiskAnnMethod, FilterHint, HnswMethod, Index, IndexMethod, IvfMethod, Key, LoadKind, NearestQuery, Probe, RowFilter,
};
use crate::memory::MemoryBudget;
use crate::storage::RowId;
use crate::value::{DataType, Decimal, Value};
use crate::vector::{Element, Layout, Shape, functions, typed};

const DIMS: u32 = 8;
const ROWS: u64 = 400;
const K: usize = 10;

fn column() -> DataType {
    typed(Shape { dims: Some(DIMS), element: Some(Element::Float32), layout: Some(Layout::Dense) }).unwrap()
}

fn methods() -> [Box<dyn IndexMethod>; 3] {
    [Box::new(DiskAnnMethod::in_memory()), Box::new(HnswMethod::in_memory()), Box::new(IvfMethod::in_memory())]
}

fn call(name: &str, args: &[Value]) -> Value {
    functions().into_iter().find(|f| f.name() == name).unwrap().call(args).unwrap()
}

fn vector(v: &[f32]) -> Value {
    let text: Vec<String> = v.iter().map(f32::to_string).collect();
    call(
        "TO_VECTOR",
        &[
            Value::Char(format!("[{}]", text.join(",")).into()),
            Value::Exact(Decimal::new(i128::from(DIMS), 0)),
            Value::Char("FLOAT32".into()),
        ],
    )
}

/// A number of `seed` in [-1, 1), the same each run.
fn unit(seed: u64) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x2545_F491_4F6C_DD1D;
    x = (x ^ (x >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let top = u16::try_from(x >> 48_u32).unwrap();
    f32::from(top) / 32_768.0 - 1.0
}

/// Row `n`'s vector, `shift` added to each element.
fn shifted(n: u64, shift: f32) -> Vec<f32> {
    (0..u64::from(DIMS)).map(|d| unit(n.wrapping_mul(64).wrapping_add(d)) + shift).collect()
}

fn point(n: u64) -> Vec<f32> {
    shifted(n, 0.0)
}

fn key(n: u64) -> Key {
    Key(vec![vector(&point(n))])
}

fn filled(method: &dyn IndexMethod) -> Arc<dyn Index> {
    let index: Arc<dyn Index> = Arc::from(method.create(&[column()]).unwrap());
    for n in 0..ROWS {
        index.insert(key(n), n).unwrap();
    }
    index
}

/// The query of a call of `metric` near `point(near)`.
fn query(metric: &str, near: u64, radius: Option<f64>) -> NearestQuery {
    let function = functions().into_iter().find(|f| f.name() == "L2_DISTANCE").unwrap();
    NearestQuery {
        function: crate::functions::ScalarRef(function),
        column: 0,
        argument: 0,
        value: vector(&point(near)),
        descending: false,
        statistics: None,
        metric: Some(metric.to_owned()),
        approximate: Some(Approximation {
            first: K,
            search_list: Some(64),
            beam_width: None,
            probes: Some(64),
            accuracy: None,
            widen: 1,
            radius,
            filter: FilterHint::None,
        }),
    }
}

fn found(index: &Arc<dyn Index>, q: &NearestQuery, filter: Option<&mut dyn RowFilter>) -> Result<Option<Vec<u64>>> {
    let budget = MemoryBudget::new(1 << 24);
    let Some(entries) = Arc::clone(index).approximate(q, &budget, filter)? else { return Ok(None) };
    Ok(Some(entries.map(|e| e.map(|(_, _, row)| row)).collect::<Result<Vec<_>>>()?))
}

/// Verifies: [DESIGN] RULES.md D29, vector_standard R10.6. An
/// entry is counted, a row with two entries answered once, at its nearer; a
/// null is not indexed, and every entry is listed by `Probe::All`.
#[test]
fn entries_are_counted_and_rows_answered_once() {
    for method in methods() {
        let index = filled(&*method);
        index.insert(key(5), 5).unwrap();
        index.insert(Key(vec![vector(&shifted(7, 0.001))]), 6).unwrap();
        index.insert(Key(vec![vector(&shifted(7, 0.002))]), 6).unwrap();
        index.insert(Key(vec![Value::Null]), 999).unwrap();
        assert_eq!(index.rows(&key(5)).unwrap(), [5], "{}", method.name());
        let rows = found(&index, &query("COSINE", 7, None), None).unwrap().unwrap();
        assert!(rows.contains(&6) && rows.contains(&7), "{}: {rows:?}", method.name());
        let unique: std::collections::HashSet<_> = rows.iter().collect();
        assert_eq!(unique.len(), rows.len(), "{}: {rows:?}", method.name());
        index.remove(&key(5), 5).unwrap();
        assert_eq!(index.rows(&key(5)).unwrap(), [5], "{}: one entry left", method.name());
        index.remove(&key(5), 5).unwrap();
        assert!(index.rows(&key(5)).unwrap().is_empty(), "{}", method.name());
        let mut all: Vec<u64> = Arc::clone(&index).search(&Probe::All, crate::index::KeyOrder::Ascending).map(|e| e.unwrap().1).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), usize::try_from(ROWS).unwrap() - 1, "{}", method.name());
        assert!(!all.contains(&999), "{}", method.name());
    }
}

/// One row in `SPARSE` a filter admits.
const SPARSE: u64 = 20;

/// Admits one row in `SPARSE`, counting the rows it is asked of.
struct Sparse(usize);

impl RowFilter for Sparse {
    fn admits(&mut self, _key: &Key, row: RowId) -> Result<bool> {
        self.0 = self.0.saturating_add(1);
        Ok(row.is_multiple_of(SPARSE))
    }
}

/// A filter that fails.
struct Failing;

impl RowFilter for Failing {
    fn admits(&mut self, _key: &Key, _row: RowId) -> Result<bool> {
        Err(crate::error::SqlError::new(Code::Api, "[DESIGN] a failing filter"))
    }
}

/// Verifies: [EXTENSION] RULES.md D94. An in-filter is asked of the
/// candidates and only rows it admits are answered, as many as asked, of
/// one in twenty, past the list the search was asked for; its first error
/// is the search's.
#[test]
fn an_in_filter_admits_rows_and_its_error_ends_the_search() {
    for method in methods() {
        let index = filled(&*method);
        let mut sparse = Sparse(0);
        let rows = found(&index, &query("COSINE", 100, None), Some(&mut sparse)).unwrap().unwrap();
        assert!(rows.iter().all(|r| r.is_multiple_of(SPARSE)), "{}: {rows:?}", method.name());
        assert!(rows.len() >= K, "{}: {rows:?}", method.name());
        assert!(sparse.0 > 0, "{}", method.name());
        let failed = found(&index, &query("COSINE", 100, None), Some(&mut Failing));
        assert_eq!(failed.err().map(|e| e.code), Some(Code::Api), "{}", method.name());
    }
}

/// Verifies: [EXTENSION] vector_standard R13.1. An index
/// declines a call of another metric, and a search whose candidates the
/// budget refuses declines too (RULES.md D38), never failing.
#[test]
fn another_metric_or_a_refused_budget_declines() {
    for method in methods() {
        let index = filled(&*method);
        assert!(found(&index, &query("EUCLIDEAN", 3, None), None).unwrap().is_none(), "{}", method.name());
        let starved = MemoryBudget::new(0);
        let declined = Arc::clone(&index).approximate(&query("COSINE", 3, None), &starved, None).unwrap();
        assert!(declined.is_none(), "{}", method.name());
    }
}

/// Verifies: [DESIGN] RULES.md D95. A locator names its version, its
/// column's format and dimensions; another of each is SQLCODE -916.
#[test]
fn a_locator_names_its_version_and_column() {
    let column = Column { dims: DIMS, element: Element::Float32 };
    for method in methods() {
        let index = method.create(&[self::column()]).unwrap();
        let locator = index.locator();
        assert!(located(&locator, column).is_ok(), "{}", method.name());
        let other = Column { dims: DIMS + 1, element: Element::Float32 };
        assert_eq!(located(&locator, other).err().map(|e| e.code), Some(Code::Corrupt), "{}", method.name());
        let mut later = locator.clone();
        if let Some(v) = later.first_mut() {
            *v = 2;
        }
        assert_eq!(located(&later, column).err().map(|e| e.code), Some(Code::Corrupt), "{}", method.name());
        let reopened = method.open(&[self::column()], &locator).unwrap();
        assert!(reopened.is_some(), "{}", method.name());
    }
}

/// Verifies: [EXTENSION] vector_standard R10.3, R3.11. A method
/// refuses a column that is no fixed dense VECTOR, two columns, and FLOAT64
/// (SQLCODE -900); it answers no comparison.
#[test]
fn a_method_refuses_columns_it_cannot_index() {
    let open = crate::vector::data_type();
    let wide = typed(Shape { dims: Some(DIMS), element: Some(Element::Float64), layout: Some(Layout::Dense) }).unwrap();
    let int = DataType::Exact { precision: crate::value::INTEGER_PRECISION, scale: 0, spelled: crate::value::Spelled::Integer };
    for method in methods() {
        for columns in [vec![open.clone()], vec![wide.clone()], vec![int.clone()], vec![column(), column()]] {
            assert_eq!(method.create(&columns).err().map(|e| e.code), Some(Code::Unsupported), "{}", method.name());
        }
        assert!(!method.supports(crate::value::CompOp::Eq), "{}", method.name());
    }
}

/// Verifies: [EXTENSION] vector_standard R7.1, §10.2 RERANK. DiskANN's
/// RERANK ON gives the whole search list to be ordered again by the exact
/// distance, and OFF the rows asked alone, as ALTER INDEX sets it.
#[test]
fn diskann_rerank_gives_the_whole_list_or_the_rows_asked() {
    let index = filled(&DiskAnnMethod::in_memory());
    let q = query("COSINE", 3, None);
    let on = found(&index, &q, None).unwrap().unwrap();
    assert!(on.len() > K, "the list of 64: {}", on.len());
    let (table, off) = described("diskann", &[("DISKANN.RERANK", "OFF")]);
    index.reconfigure((&table, &off));
    assert_eq!(found(&index, &q, None).unwrap().unwrap().len(), K);
}

/// A table T and an index T_V of `method` on its column 0, of the
/// options `options`.
fn described(method: &str, options: &[(&str, &str)]) -> (crate::catalog::TableDesc, crate::catalog::IndexDesc) {
    let name = crate::catalog::QualifiedName { auth: "A".into(), ident: "T".into() };
    let table = crate::catalog::TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name.clone(),
        columns: vec![],
        constraints: vec![],
        engine: crate::engine::rows::ROW_STORE.into(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    };
    let index = crate::catalog::IndexDesc {
        name: "T_V".into(),
        table: name,
        columns: vec![0],
        method: method.into(),
        unique: false,
        options: options.iter().map(|(k, v)| ((*k).into(), Value::Char((*v).into()))).collect(),
        collations: Vec::new(),
        nulls: false,
        expressions: Vec::new(),
    };
    (table, index)
}

/// COSINE of `a` and `b` summed by three separate folds, the reference the
/// distances measured by kept norms must match.
fn folded_cosine(a: &[f32], b: &[f32]) -> f32 {
    use crate::kernels::DistanceTerm::Dot;
    use crate::kernels::portable::distance::distance_f32;
    let scale = (distance_f32(a, a, Dot) * distance_f32(b, b, Dot)).sqrt();
    if scale > 0.0 { 1.0 - distance_f32(a, b, Dot) / scale } else { 1.0 }
}

/// Verifies: [DESIGN] RULES.md D95. Each method measures COSINE by the
/// norms it keeps with its vectors and works out once for a query, and its
/// distances are bit for bit those of the three folds, a zero vector's
/// among them.
#[test]
fn cosine_by_kept_norms_is_bit_for_bit() {
    for method in methods() {
        let index = filled(&*method);
        index.insert(Key(vec![vector(&[0.0; 8])]), ROWS).unwrap();
        let q = query("COSINE", 11, None);
        let budget = MemoryBudget::new(1 << 24);
        let entries = Arc::clone(&index).approximate(&q, &budget, None).unwrap().unwrap();
        let near = point(11);
        for (distance, _, row) in entries.map(Result::unwrap) {
            let stored = if row == ROWS { vec![0.0; 8] } else { point(row) };
            assert_eq!(distance.to_bits(), f64::from(folded_cosine(&near, &stored)).to_bits(), "{} row {row}", method.name());
        }
    }
}

/// Verifies: [DESIGN] RULES.md D95. The adapters' COSINE given kept squared
/// norms is bit for bit the folded COSINE, of a zero vector too, and only
/// COSINE is measured by norms.
#[test]
fn normed_cosine_is_the_folded_one_bit_for_bit() {
    use crate::vector::kernels::squared_norm;
    use crate::vector::metric::{built_in_metrics, metric_named};
    let metrics = built_in_metrics();
    let cosine = metric_named(&metrics, "COSINE").unwrap();
    let column = Column { dims: 33, element: Element::Float32 };
    let normed = super::normed(&cosine).unwrap();
    let disk = super::disk_metric(&cosine, column);
    let zero = vec![0.0_f32; 33];
    for n in 0..64_u64 {
        let (a, b) = ((0..33).map(|d| unit(n * 97 + d)).collect::<Vec<f32>>(), (0..33).map(|d| unit(n * 89 + d + 5)).collect::<Vec<f32>>());
        for (x, y) in [(&a, &b), (&a, &zero), (&zero, &b)] {
            let want = folded_cosine(x, y).to_bits();
            assert_eq!(normed((x, squared_norm(x)), (y, squared_norm(y))).to_bits(), want, "{n}");
            assert_eq!(disk.normed((x, squared_norm(x)), (y, squared_norm(y))).to_bits(), want, "{n}");
        }
    }
    assert!(super::normed(&metric_named(&metrics, "EUCLIDEAN").unwrap()).is_none());
}

/// Verifies: [EXTENSION] vector_standard R3.11, R10.6. An insert
/// alone never finds a duplicate, as no UNIQUE vector index is made; every
/// entry is estimated and counted as a distinct key, no comparison; a
/// search by comparison and a key of two columns are refused; a load skips
/// nulls and fails with its entries' first error; a dropped index frees its
/// pages once its last reader lets it go.
#[test]
fn every_method_answers_counts_and_refuses_comparisons() {
    for method in methods() {
        let index = filled(&*method);
        assert!(!index.insert_alone(key(ROWS), ROWS).unwrap(), "{}", method.name());
        let live = usize::try_from(ROWS + 1).unwrap();
        assert_eq!(index.estimate(&Probe::All), Some(live), "{}", method.name());
        assert_eq!(index.estimate(&Probe::Columns(Vec::new())), None, "{}", method.name());
        assert_eq!(index.distinct_keys(), Some(f64::from(u32::try_from(live).unwrap())), "{}", method.name());
        let refused = Arc::clone(&index).search(&Probe::Columns(Vec::new()), crate::index::KeyOrder::Ascending).next().unwrap();
        assert!(refused.is_err(), "{}", method.name());
        assert!(index.insert(Key(vec![vector(&point(1)), vector(&point(2))]), 1).is_err(), "{}", method.name());
        let loaded: Arc<dyn Index> = Arc::from(method.create(&[column()]).unwrap());
        let work = crate::spill::WorkAreas::new(MemoryBudget::new(usize::MAX));
        let entries = vec![Ok((key(1), 1)), Ok((Key(vec![Value::Null]), 2)), Ok((key(3), 3))];
        loaded.load(&mut entries.into_iter(), (&work, crate::spill::Area::new(4_096, 64))).unwrap();
        assert_eq!(loaded.estimate(&Probe::All), Some(2), "{}", method.name());
        let failing: Arc<dyn Index> = Arc::from(method.create(&[column()]).unwrap());
        let broken = vec![Ok((key(1), 1)), Err(crate::error::SqlError::new(Code::Api, "[DESIGN] a failing entry"))];
        let failed = failing.load(&mut broken.into_iter(), (&work, crate::spill::Area::new(4_096, 64)));
        assert_eq!(failed.err().map(|e| e.code), Some(Code::Api), "{}", method.name());
        index.discard();
        drop(index);
    }
}

/// Verifies: [DESIGN] RULES.md D1569, D1565. An IVF index's whole load,
/// which trains on every entry before it writes any, runs its passes on a
/// fill's workers. Its load beside writers, an insert of each entry, is
/// inserts on every worker at once instead.
#[test]
fn an_ivf_whole_load_runs_on_a_fills_workers() {
    let index: Arc<dyn Index> = Arc::from(IvfMethod::in_memory().create(&[column()]).unwrap());
    assert!(index.spread_load(LoadKind::Whole).is_some());
    assert!(index.spread_load(LoadKind::BesideWriters).is_none());
    assert!(index.concurrent_load(LoadKind::BesideWriters).is_some());
    assert!(index.concurrent_load(LoadKind::Whole).is_none());
}

/// Verifies: [DESIGN] RULES.md D1569, D1565. An HNSW index that keeps
/// codes trains its quantizer on every entry of a whole load before it
/// links any, so that load runs its pieces on a fill's workers. Without a
/// quantizer its whole load is inserts at once, and beside writers it is
/// so either way.
#[test]
fn a_quantized_hnsw_whole_load_runs_on_a_fills_workers() {
    let (table, desc) = described("hnsw", &[("HNSW.QUANTIZER", "SQ8")]);
    let quantized: Arc<dyn Index> = Arc::from(HnswMethod::in_memory().create_on(&[column()], (&table, &desc)).unwrap());
    assert!(quantized.spread_load(LoadKind::Whole).is_some());
    assert!(quantized.concurrent_load(LoadKind::Whole).is_none());
    assert!(quantized.concurrent_load(LoadKind::BesideWriters).is_some());
    let plain: Arc<dyn Index> = Arc::from(HnswMethod::in_memory().create(&[column()]).unwrap());
    assert!(plain.spread_load(LoadKind::Whole).is_none());
    assert!(plain.concurrent_load(LoadKind::Whole).is_some());
}

/// Verifies: [DESIGN] RULES.md D1495, D1565, D1569. An index opened by
/// its locator, its engine deferred to its first use, offers the loads the
/// index made does. IVF's and DiskANN's whole loads spread, and an HNSW
/// index's does once it keeps codes, and each method's load beside writers
/// is inserts at once.
#[test]
fn an_index_reopened_offers_the_parallel_loads() {
    for method in methods() {
        let made = method.create(&[column()]).unwrap();
        let reopened: Arc<dyn Index> = Arc::from(method.open(&[column()], &made.locator()).unwrap().unwrap());
        assert!(reopened.concurrent_load(LoadKind::BesideWriters).is_some(), "{}", method.name());
        assert_eq!(reopened.spread_load(LoadKind::Whole).is_some(), method.name() != "hnsw", "{}", method.name());
    }
    let (table, desc) = described("hnsw", &[("HNSW.QUANTIZER", "SQ8")]);
    let method = HnswMethod::in_memory();
    let made = method.create_on(&[column()], (&table, &desc)).unwrap();
    let reopened: Arc<dyn Index> = Arc::from(method.open_on(&[column()], &made.locator(), (&table, &desc)).unwrap().unwrap());
    assert!(reopened.spread_load(LoadKind::Whole).is_some());
}

/// Adds `n` entries of rows from 0, then a null, to an empty index of
/// `method` built beside writers, as one part, and gives the index and the
/// entries it counted.
fn added_in_runs(method: &dyn IndexMethod, n: u64) -> (Arc<dyn Index>, u64) {
    let index: Arc<dyn Index> = Arc::from(method.create(&[column()]).unwrap());
    let mut entries = (0..n).map(|r| Ok((key(r), r))).chain(std::iter::once(Ok((Key(vec![Value::Null]), n))));
    let mut added = 0_u64;
    index.concurrent_load(LoadKind::BesideWriters).unwrap().add_each(&mut entries, &mut added).unwrap();
    (index, added)
}

/// Verifies: [DESIGN] RULES.md D1565. A part's entries added beside
/// writers as runs of inserts are each found under its vector and
/// counted, a null among them added as nothing, of each method. Of an IVF
/// index, past two runs' length, each found on both sides of each run's
/// end. An error ends the adds, and the runs written before it stay
/// counted.
#[test]
fn a_parts_entries_are_inserted_in_runs() {
    for method in methods() {
        let (index, added) = added_in_runs(&*method, 300);
        assert_eq!(added, 301, "{}", method.name());
        for r in [0, 150, 299] {
            assert_eq!(index.rows(&key(r)).unwrap(), [r], "{}: row {r}", method.name());
        }
    }
    let (index, added) = added_in_runs(&IvfMethod::in_memory(), 9_000);
    assert_eq!(added, 9_001);
    for r in [0, 4_095, 4_096, 8_191, 8_192, 8_999] {
        assert_eq!(index.rows(&key(r)).unwrap(), [r], "row {r}");
    }
    let failing: Arc<dyn Index> = Arc::from(IvfMethod::in_memory().create(&[column()]).unwrap());
    let mut broken =
        (0..5_000).map(|r| Ok((key(r), r))).chain(std::iter::once(Err(crate::error::SqlError::new(Code::Io, "[DESIGN] read"))));
    let mut counted = 0_u64;
    let error = failing.concurrent_load(LoadKind::BesideWriters).unwrap().add_each(&mut broken, &mut counted);
    assert_eq!(error.unwrap_err().code, Code::Io);
    assert_eq!(counted, 4_096, "the one run written");
}

/// Verifies: [DESIGN] RULES.md D3935. What a candidate is counted as holds
/// one as a stream gives it, its distance, key and row and the one value
/// of its key, with no slack, and a round's candidate fits it too.
#[test]
fn a_candidate_is_counted_as_the_bytes_it_holds() {
    let key = super::entry_key();
    let held = size_of::<(f64, Key, RowId)>().saturating_add(key.0.len().saturating_mul(size_of::<Value>()));
    assert_eq!(super::CANDIDATE_BYTES, held);
    // A round's candidate, `exec/nearest/rounds.rs`.
    assert!(size_of::<(f32, u64, usize, f32)>() <= super::CANDIDATE_BYTES);
}
