//! Unit tests of late columns (`late.rs`).

use std::sync::Mutex;

use super::*;
use crate::error::{Code, SqlError};
use crate::storage::{Ints, Mask};

/// A source whose value of a place is ten times it. It notes the places it
/// was asked to decode, and fails if asked for place 99.
#[derive(Default)]
struct Tens {
    asked: Mutex<Vec<Vec<u32>>>,
}

impl LateSource for Tens {
    fn decode(&self, _column: usize, positions: &[u32]) -> Result<Column> {
        if positions.contains(&99) {
            return Err(SqlError::new(Code::Corrupt, "a damaged page"));
        }
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(positions.to_vec());
        }
        Ok(Column::Ints(Ints::new(positions.iter().map(|&p| i64::from(p).saturating_mul(10)).collect(), 0, None)))
    }
}

/// The values of `column` as text.
fn shown(column: &Column) -> Vec<String> {
    column.values().iter().map(ToString::to_string).collect()
}

/// Verifies: [DESIGN] RULES.md D361, late columns. A late column is decoded
/// of the rows kept alone, the others null, each place once. Gathered by a
/// join as places, with a row taken twice and one paired with none, it is
/// decoded of them. Read before it is resolved, it is decoded whole. A
/// failure of its source is raised as it is resolved.
#[test]
fn late_columns_are_decoded_of_the_rows_kept() {
    let tens = Arc::new(Tens::default());
    let source: Arc<dyn LateSource> = Arc::<Tens>::clone(&tens);
    let late = Late::new(Arc::clone(&source), 3, vec![2, 5, 7, 11].into());
    assert_eq!(late.len(), 4);
    assert_eq!(shown(&late.resolved(Some(&[1, 3]), &crate::kernels::Portable).unwrap()), ["NULL", "50", "NULL", "110"]);
    assert_eq!(tens.asked.lock().unwrap().pop(), Some(vec![5, 11]), "the places kept alone");
    let joined = late.gathered(&[Some(3), None, Some(0), Some(3)]);
    assert_eq!(joined.len(), 4);
    assert_eq!(shown(&joined.resolved(None, &crate::kernels::Portable).unwrap()), ["110", "NULL", "20", "110"]);
    assert_eq!(tens.asked.lock().unwrap().pop(), Some(vec![2, 11]), "each place once, ascending");
    let twice = joined.gathered(&[Some(2), Some(1)]);
    assert_eq!(shown(&twice.resolved(Some(&[0, 1]), &crate::kernels::Portable).unwrap()), ["20", "NULL"]);
    assert_eq!(shown(&Column::Late(late.clone())), ["20", "50", "70", "110"], "read before it is resolved");
    let mut batch = Batch { columns: vec![Column::Late(late), Column::from(vec![Value::Bool(true); 4])], rows: 4 };
    assert!(batch.has_late());
    batch.resolve(Some(&[0]), &crate::kernels::Portable).unwrap();
    assert!(!batch.has_late());
    assert_eq!(shown(&batch.columns[0]), ["20", "NULL", "NULL", "NULL"]);
    let damaged = Late::new(source, 0, vec![1, 99].into());
    assert!(damaged.resolved(None, &crate::kernels::Portable).is_err());
    assert!(damaged.resolved(Some(&[0]), &crate::kernels::Portable).is_ok(), "the damaged place not read");
}

/// Verifies: [DESIGN] RULES.md D1162. Of a column no join gathered, the
/// rows kept, ascending and each once, are decoded of their places and
/// each given its own, as the rows of any order are. The cases are the
/// first and last rows, rows past its end left out, and the same rows
/// given out of order, which take the general path. MC/DC of the rows taken
/// in order pairs no picks and rows ascending (taken) against a join's
/// picks, and against rows given twice or out of order.
#[test]
fn rows_kept_in_order_are_decoded_of_their_places_alone() {
    let tens = Arc::new(Tens::default());
    let source: Arc<dyn LateSource> = Arc::<Tens>::clone(&tens);
    let late = Late::new(source, 0, vec![1, 4, 6, 8, 9].into());
    let resolved = |rows: &[u32]| shown(&late.resolved(Some(rows), &crate::kernels::Portable).unwrap());
    assert_eq!(resolved(&[0, 2, 4, 7]), ["10", "NULL", "60", "NULL", "90"]);
    assert_eq!(tens.asked.lock().unwrap().pop(), Some(vec![1, 6, 9]), "the places of the rows kept, row 7 past its end");
    assert_eq!(resolved(&[4, 0, 2]), ["10", "NULL", "60", "NULL", "90"], "out of order, alike");
    assert_eq!(resolved(&[3, 3]), ["NULL", "NULL", "NULL", "80", "NULL"], "a row given twice");
    assert_eq!(resolved(&[]), ["NULL", "NULL", "NULL", "NULL", "NULL"]);
    let joined = late.gathered(&[Some(4), Some(1)]);
    assert_eq!(shown(&joined.resolved(Some(&[0, 1]), &crate::kernels::Portable).unwrap()), ["90", "40"], "a join's picks");
}

/// Verifies: [DESIGN] RULES.md D1267, a late column that holds its
/// lengths. The lengths are given as held, with a null's null. Gathered by
/// a join, they follow its picks, with a row taken twice, one paired with
/// none and one whose value is null. `Batch::resolve` leaves the column
/// late and asks its source for nothing, while one not measured beside it
/// is decoded. A reader of its values still reads what the scan would have
/// given, decoded whole. Lengths not one a place are not held. MC/DC of
/// what resolve decodes pairs measured (left) against not (decoded).
#[test]
fn a_measured_late_column_gives_its_lengths_and_is_left_late() {
    let tens = Arc::new(Tens::default());
    let source: Arc<dyn LateSource> = Arc::<Tens>::clone(&tens);
    let lengths = Ints::new(vec![4, 0, 9, 1], 0, Some(Mask::from_bools(&[false, true, false, false])));
    let late = Late::new(Arc::clone(&source), 3, vec![2, 5, 7, 11].into()).measured(lengths);
    assert!(late.is_measured());
    assert_eq!(shown(&Column::Ints(late.lengths().unwrap())), ["4", "NULL", "9", "1"]);
    let joined = late.gathered(&[Some(3), None, Some(0), Some(3), Some(1)]);
    assert_eq!(shown(&Column::Ints(joined.lengths().unwrap())), ["1", "NULL", "4", "1", "NULL"]);
    assert_eq!(shown(&Column::Ints(joined.gathered(&[Some(2), Some(4)]).lengths().unwrap())), ["4", "NULL"]);
    let plain = Late::new(Arc::clone(&source), 3, vec![2, 5].into());
    assert!(!plain.is_measured() && plain.lengths().is_none());
    assert!(!plain.clone().measured(Ints::new(vec![1], 0, None)).is_measured(), "one length of two places");
    let mut batch = Batch { columns: vec![Column::Late(late.clone()), Column::Late(plain)], rows: 2 };
    batch.resolve(None, &crate::kernels::Portable).unwrap();
    assert!(matches!(batch.columns[0], Column::Late(_)) && !matches!(batch.columns[1], Column::Late(_)));
    assert_eq!(*tens.asked.lock().unwrap(), vec![vec![2, 5]], "the measured column asked its source for nothing");
    assert_eq!(shown(&Column::Late(late)), ["20", "50", "70", "110"], "its values are still the scan's");
}
