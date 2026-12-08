//! Unit tests of the spill areas' encodings when a table's cannot be had
//! (RULES.md D48, R-TEST-2 robustness).

use super::*;
use crate::catalog::{Catalog, ColumnDesc, MemoryCatalog};
use crate::engine::rows::ROW_STORE;
use crate::value::{DataType, Spelled, Value};

/// Table A.T of the row store, its rows passed through `encodings`.
fn table(encodings: &str) -> TableDesc {
    let column = ColumnDesc {
        name: "K".into(),
        data_type: DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Numeric },
        not_null: true,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    };
    TableDesc {
        periods: Vec::new(),
        typed: None,
        name: QualifiedName { auth: "A".into(), ident: "T".into() },
        columns: vec![column],
        constraints: vec![],
        engine: ROW_STORE.into(),
        options: vec![(ENCODINGS.to_owned(), Value::Char(encodings.into()))],
        generation: 0,
        temporary: None,
        span: 0,
    }
}

/// Verifies: [EXTENSION] RULES.md D41, D48. A table whose encodings cannot
/// be had is passed over, as none of its rows can spill, so the database
/// still opens.
#[test]
fn a_table_seal_not_had_is_passed_over() {
    let mut catalog = MemoryCatalog::default();
    catalog.create_schema("A", "A", vec![table("NOT REGISTERED")]);
    let st = State::with_builtins(Box::new(catalog));
    assert!(st.spill_encodings().unwrap().stages().is_empty());
}

/// Verifies: [EXTENSION] RULES.md D48. With no table encoded, nothing
/// spills through any encoding.
#[test]
fn no_table_encoded_spills_through_none() {
    let mut catalog = MemoryCatalog::default();
    catalog.create_schema("A", "A", vec![table("")]);
    let st = State::with_builtins(Box::new(catalog));
    assert!(st.spill_encodings().unwrap().stages().is_empty());
}
