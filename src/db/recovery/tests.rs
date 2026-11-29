//! Unit tests of how recovery takes back an index's entries (RULES.md
//! R-TEST-2 robustness).

use std::sync::Arc;

use super::*;
use crate::index::{Entries, KeyOrder, Probe};
use crate::value::Value;

/// An index that keeps every entry it is told to remove.
struct Stuck;

impl Index for Stuck {
    fn insert(&self, _key: Key, _row: RowId) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _key: &Key, _row: RowId) -> Result<()> {
        Ok(())
    }
    fn rows(&self, _key: &Key) -> Result<Vec<RowId>> {
        Ok(vec![7])
    }
    fn estimate(&self, _probe: &Probe) -> Option<usize> {
        None
    }
    fn search(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Entries {
        Box::new(std::iter::empty())
    }
}

/// Verifies: [DESIGN] Taking back the entries of a row
/// an index never lets go fails with SQLCODE -910 once the bound is
/// reached. A row the index does not hold needs nothing. Regression test.
/// The bound was reached silently, and recovery went on with the entry
/// still there.
#[test]
fn a_row_an_index_never_lets_go_fails_to_be_taken_back() {
    let key = Key(vec![Value::Null]);
    let e = take_back(&Stuck, &key, 7).unwrap_err();
    assert_eq!(e.code, Code::Api, "{e:?}");
    assert!(take_back(&Stuck, &key, 8).is_ok());
}
