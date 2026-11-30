//! Unit tests of a read told to the row store without its rows
//! (`TableStorage::read_by_conjunction`, RULES.md D1460).

use super::small_pool;
use crate::engine::rows::{NO_TRANSACTION, RowTable, TableOptions};
use crate::error::Code;
use crate::index::Probe;
use crate::storage::{Condition, Conjunction, TableStorage};
use crate::value::{CompOp, DataType, Decimal, Spelled, Value};

/// INTEGER.
const INTEGER: DataType = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };

/// A row of the number `n`.
fn row(n: i128) -> Vec<Value> {
    vec![Value::Exact(Decimal::new(n, 0))]
}

/// Verifies: [DESIGN] RULES.md D1460. A transaction told it reads the
/// rows where the column is 5 reads no row, yet a row of 5 another
/// transaction commits meanwhile makes it conflict at commit (SQLCODE
/// -911), as a scan of those rows would. A row of 7 does not.
#[test]
fn a_read_told_without_its_rows_is_checked_at_commit() {
    for (written, conflicts) in [(5, true), (7, false)] {
        let table = RowTable::create(&small_pool(), &[INTEGER], TableOptions::default()).unwrap();
        table.insert(NO_TRANSACTION, row(1)).unwrap();
        let five = Conjunction::of(Condition { columns: vec![0], probe: Probe::Compare { op: CompOp::Eq, value: row(5).remove(0) } });
        table.begin(40, 1).unwrap();
        table.read_by_conjunction(40, &[0], &five).unwrap();
        table.begin(41, 1).unwrap();
        table.insert(41, row(written)).unwrap();
        table.validate(41, 3).unwrap();
        table.commit(41, 3);
        table.insert(40, row(2)).unwrap();
        let reader = table.validate(40, 4).err().map(|e| e.code);
        assert_eq!(reader, conflicts.then_some(Code::Conflict), "a row of {written}");
    }
}
