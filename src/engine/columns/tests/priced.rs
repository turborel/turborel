//! What a chunk of texts coded by symbols is priced at and what it
//! takes, as its group holds its table (RULES.md D1342).

use super::*;

/// Verifies: [DESIGN] RULES.md D1342, what a chunk coded by its group's
/// table is priced at and what it takes. It is priced as a chunk with a
/// table of its own was, so a few texts, which a table of their own
/// would make larger than plain, stay plain and the group holds no table
/// of them. A chunk of many is coded by the group's table and takes its
/// codes by it, one byte and none of the table, so as many texts fit a
/// page as the bytes written say, one more passing it.
#[test]
fn a_chunk_is_priced_by_a_table_of_its_own_and_takes_its_groups_codes() {
    let texts: Vec<Value> = (0..2000_u32).map(|k| Value::Char(format!("customer{k}@mail{}.example.com", k % 7).into())).collect();
    let fields = Fields::of(&TEXT, texts.iter().cloned()).unwrap();
    let few = fields.chunk(&TEXT, 0, (6, true)).unwrap();
    assert_eq!(few[0], VARYING, "a few texts stay plain");
    assert!(fields.coded_by().is_none(), "no chunk coded, no table held");
    let fit = fields.fitting(&TEXT, 0, (4096, true));
    let (whole, past) = (fields.chunk(&TEXT, 0, (fit, true)).unwrap(), fields.chunk(&TEXT, 0, (fit.saturating_add(1), true)).unwrap());
    assert_eq!((whole[0], past[0]), (FSST, FSST), "coded by the group's table");
    assert!(whole.len() <= 4096 && past.len() > 4096, "{fit} fit: {} then {}", whole.len(), past.len());
    assert!(fields.coded_by().is_some());
}
