//! A hybrid index's part taking the rows (RULES.md D1584). Of a vector part
//! whose structure is logged, recovery and a copy following mend its text
//! part alone, by keys of both columns; of one whose structure is not, the
//! whole index.

use super::*;

/// A hybrid index of an IVF part.
fn of_ivf(method: &HybridMethod) -> Arc<dyn Index> {
    let ivf = desc(vec![(VECTOR_METHOD_OPTION.to_owned(), Value::Char("IVF".into()))]);
    let table = TableDesc {
        periods: Vec::new(),
        typed: None,
        name: ivf.table.clone(),
        columns: vec![],
        constraints: vec![],
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    };
    Arc::from(method.create_on(&columns(), (&table, &ivf)).unwrap())
}

/// Verifies: [DESIGN] RULES.md D1584. A hybrid index of an HNSW part, whose
/// links are logged, has a part taking the rows. A key of both columns
/// loaded, inserted, found and removed through it reaches the text part
/// alone; a key of a null text, nothing. Its searches and estimates are
/// the text part's, cut by row. One of an IVF part, not logged, has none.
#[test]
fn the_part_taking_the_rows_is_the_text_part() {
    let method = in_memory();
    let index: Arc<dyn Index> = Arc::from(method.create(&columns()).unwrap());
    assert!(index.logs_structure());
    let part = Arc::clone(&index).unlogged_part().unwrap();
    let work = crate::spill::WorkAreas::new(MemoryBudget::new(usize::MAX));
    let loaded = vec![Ok((key(Some("lazy dog"), Some(&NEAR_EAST)), 3)), Ok((key(None, Some(&EAST)), 4))];
    part.load(&mut loaded.into_iter(), (&work, crate::spill::Area::new(4_096, 64))).unwrap();
    part.insert(key(Some("quick brown fox"), Some(&EAST)), 1).unwrap();
    part.insert(key(None, Some(&NORTH)), 2).unwrap();
    assert_eq!(every_row(&index), [1, 3], "the text part's rows, the vector part's none");
    assert_eq!(part.rows(&key(Some("lazy dog"), None)).unwrap(), [3]);
    assert_eq!(part.rows(&key(None, Some(&NORTH))).unwrap().len(), 0);
    assert_eq!(index.rows(&key(None, Some(&EAST))).unwrap().len(), 0, "the vector part untouched");
    assert_eq!(every_row(&part), [1, 3]);
    assert_eq!(part.estimate(&Probe::All), index.estimate(&Probe::All));
    part.remove(&key(Some("quick brown fox"), Some(&EAST)), 1).unwrap();
    part.remove(&key(None, Some(&NORTH)), 2).unwrap();
    assert_eq!(every_row(&index), [3]);
    assert_eq!(part.insert(Key(vec![Value::Null]), 9).unwrap_err().code, Code::Api, "a key of one column");
    assert!(Arc::clone(&of_ivf(&method)).unlogged_part().is_none());
    let function = ScalarRef(Arc::new(crate::fulltext::matches::TextMatches));
    let call =
        Probe::Predicate { predicate: Box::new(Predicate { function, column: TEXT, argument: Some(0) }), value: Value::Char("dog".into()) };
    assert_eq!(crate::index::scan_cut_order(HYBRID_METHOD, &call), Some("row"), "its text searches cut as its full-text part's");
}
