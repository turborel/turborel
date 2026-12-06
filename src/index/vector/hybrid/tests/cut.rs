//! A hybrid index's searches cut as its parts cut theirs (RULES.md
//! D1579, D1582). Of a SPARSE vector part, its nearest reads are cut by
//! row as the inverted index's are, each part that part's, of the
//! projected key; of its text, by the full-text part; and of a graph
//! part, into shares of its whole walk (D1584).

use super::*;
use crate::catalog::IndexDesc;
use crate::index::{NeighbourEntries, nearest_cut_of};
use crate::vector::value_of;

/// VECTOR(100, FLOAT32, SPARSE).
fn sparse_column() -> DataType {
    typed(Shape { dims: Some(100), element: Some(Element::Float32), layout: Some(Layout::Sparse) }).unwrap()
}

/// A sparse vector of `entries`, (dimension, weight) pairs, as a value.
fn sparse(entries: &[(u32, f32)]) -> Value {
    value_of(crate::engine::sparse::SparseVector::new(100, entries.iter().copied()).unwrap().image())
}

/// The descriptor of a hybrid index of an inverted vector part.
fn inverted() -> IndexDesc {
    desc(vec![(VECTOR_METHOD_OPTION.to_owned(), Value::Char("INVERTED".into()))])
}

/// The rows of `entries`, sorted.
fn rows_of(entries: NeighbourEntries) -> Vec<RowId> {
    let mut rows: Vec<RowId> = entries.map(|e| e.unwrap().2).collect();
    rows.sort_unstable();
    rows
}

/// Verifies: [DESIGN] RULES.md D1579, D1582. A hybrid index of an inverted
/// part, asked a DOT search of its vector column, cuts it as that part
/// does, and its parts' candidates are the whole's, each once, of the
/// projected key. A search of its text column is not cut, and one of an
/// HNSW part is cut into shares of its whole walk. The order EXPLAIN names
/// is the part's.
#[test]
fn a_hybrid_index_cuts_as_its_part_does() {
    let method = in_memory();
    let table = TableDesc {
        periods: Vec::new(),
        typed: None,
        name: inverted().table.clone(),
        columns: vec![],
        constraints: vec![],
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    };
    let both = [DataType::varying(100), sparse_column()];
    let index: Arc<dyn Index> = Arc::from(method.create_on(&both, (&table, &inverted())).unwrap());
    for row in 0..2_000_u16 {
        let k = Key(vec![
            Value::Char(format!("text {row}").into()),
            sparse(&[(u32::from(row % 9), f32::from((row % 13).saturating_add(1))), (40, 1.0)]),
        ]);
        index.insert(k, u64::from(row)).unwrap();
    }
    let q = NearestQuery { value: sparse(&[(4, 1.0)]), metric: Some("DOT".to_owned()), ..query(VECTOR, &ONES, 5_000) };
    let cuts = index.nearest_cuts(&q, 6).unwrap();
    assert!(!cuts.is_empty(), "cut");
    let budget = MemoryBudget::new(usize::MAX);
    let projected = index.key_projection().unwrap().project(&key(None, None)).unwrap();
    let mut all = Vec::new();
    for n in 0..=cuts.len() {
        let part: Vec<_> = Arc::clone(&index).nearest_part(&q, &budget, None, (&cuts, n)).unwrap().unwrap().map(|e| e.unwrap()).collect();
        assert!(part.iter().all(|(_, k, _)| *k == projected), "of the projected key");
        all.extend(part.into_iter().map(|(_, _, row)| row));
    }
    all.sort_unstable();
    assert_eq!(all, rows_of(Arc::clone(&index).approximate(&q, &budget, None).unwrap().unwrap()));
    assert_eq!(index.nearest_cuts(&NearestQuery { column: TEXT, ..q.clone() }, 6), None);
    let hnsw: Arc<dyn Index> = Arc::from(method.create(&columns()).unwrap());
    let shares = hnsw.nearest_cuts(&query(VECTOR, &ONES, 5), 6).unwrap();
    assert!(crate::index::Shares::of(&shares).is_some(), "shares of the HNSW part's walk");
    assert_eq!(nearest_cut_of(&inverted(), VECTOR), Some("row"));
    assert_eq!(nearest_cut_of(&desc(Vec::new()), VECTOR), Some(crate::index::WALK_ORDER));
    assert_eq!(nearest_cut_of(&inverted(), TEXT), crate::index::nearest_cut_order(crate::index::FULLTEXT_METHOD));
}

/// Verifies: [DESIGN] RULES.md D1570, D1582. A populated hybrid index cuts
/// a probe of each kind exactly when its method says before the read that
/// it does, a call of its text alone, as its full-text part cuts it, and
/// not a call of its vector or every entry.
#[test]
fn a_hybrid_index_cuts_each_kind_of_probe_as_its_method_says() {
    let index: Arc<dyn Index> = Arc::from(in_memory().create(&columns()).unwrap());
    for row in 0..1_500_u16 {
        let text = format!("common word{} kind{}", row % 40, row % 7);
        index.insert(key(Some(&text), Some(&[f64::from(row % 9), 1.0_f64, 0.0_f64, 0.0_f64])), u64::from(row)).unwrap();
    }
    let call = |column| {
        let function = ScalarRef(Arc::new(crate::fulltext::matches::TextMatches));
        Probe::Predicate { predicate: Box::new(Predicate { function, column, argument: Some(0) }), value: Value::Char("common".into()) }
    };
    let probes = crate::index::cut_check::every_kind(&Value::Char("common".into()), vec![call(TEXT), call(VECTOR)]);
    assert_eq!(crate::index::cut_check::agrees(&index, HYBRID_METHOD, &probes), 1, "a call of its text alone");
}

/// Verifies: [DESIGN] RULES.md R-TEST-8, D1570, D1582. MC/DC of
/// `cut_probe`, `a call && of its text column`. A call of its text is
/// cut, one of its vector is not, the column deciding, and every entry is
/// not, the kind deciding.
#[test]
fn a_hybrid_probe_is_cut_by_each_condition() {
    let call = |column| {
        let function = ScalarRef(Arc::new(crate::fulltext::matches::TextMatches));
        Probe::Predicate { predicate: Box::new(Predicate { function, column, argument: Some(0) }), value: Value::Char("x".into()) }
    };
    assert!(cut_probe(&call(TEXT)), "both true");
    assert!(!cut_probe(&call(VECTOR)), "the column decides");
    assert!(!cut_probe(&Probe::All), "the kind decides");
}
