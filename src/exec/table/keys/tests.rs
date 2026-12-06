//! Unit tests of the lanes of a table's keys: equal as the bytes `put_key`
//! gives are, of every type a lane holds and across them (RULES.md D356).

use super::*;
use crate::storage::mask::mask_of;
use crate::storage::{Column, Ints, Texts};
use crate::value::Datetime;
use crate::value::Decimal;
use crate::value::datetime::Moment;

/// The exact number of `units` at `scale`.
fn exact(units: i128, scale: u32) -> Value {
    Value::Exact(Decimal::new(units, scale))
}

/// A datetime of `utc`, displaced by `zone` minutes, with a zone.
fn instant(utc: i64, zone: i16) -> Value {
    Value::Datetime(Datetime { moment: Moment::Timestamp, utc, zone, zoned: true, precision: 0 })
}

/// The values a lane is tried with: of each type a lane holds, the same
/// value held two ways, and nulls.
fn tried() -> Vec<Value> {
    vec![
        exact(1, 0),
        exact(10, 1),
        exact(100, 2),
        exact(2, 0),
        exact(i128::from(i64::MAX).saturating_add(1), 0),
        Value::Approx(0.0),
        Value::Approx(-0.0),
        Value::Approx(1.0),
        Value::Approx(f64::NAN),
        instant(60_000_000, 0),
        instant(60_000_000, 120),
        instant(0, 0),
        Value::Bool(true),
        Value::Bool(false),
        Value::Char("ab".into()),
        Value::Char("ab   ".into()),
        Value::Char("ab c".into()),
        Value::Char(String::new().into()),
        Value::Null,
    ]
}

/// The bytes `put_key` gives of `v`.
fn key_of(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    put_key(Cell::Value(v), &mut out);
    out
}

/// Keys of one lane, a group each of `values`.
fn lane_of(values: &[Value]) -> Keys {
    let mut keys = Keys::new(1);
    for v in values {
        keys.push(Key::Values(std::slice::from_ref(v)));
    }
    keys
}

/// Whether group `g` of `keys` equals `cell`, given as the one value of a key.
fn equal_to(keys: &Keys, g: usize, cell: Cell<'_>, scratch: &mut Vec<u8>) -> bool {
    keys.equal(g, Key::Values(&[cell.to_value()]), scratch)
}

/// Verifies: [DESIGN] (RULES.md D356, D3900) A lane holding any value finds it
/// equal to another exactly as their keys' bytes are equal: 1, 1.0 and 1.00
/// alike, -0 as 0, two displacements of one instant alike, texts without their
/// trailing spaces, a null equal to a null alone, values of two types never;
/// compared as a value, as a group of another table and as a group of keys of
/// the same form by their rows; and gives each group's value as it was first
/// given.
#[test]
fn lanes_equal_as_their_keys_bytes() {
    let values = tried();
    let mut scratch = Vec::new();
    for first in &values {
        let lane = lane_of(std::slice::from_ref(first));
        assert_eq!(format!("{:?}", lane.values(0)[0]), format!("{first:?}"), "kept as given");
        for other in &values {
            let expected = key_of(first) == key_of(other);
            assert_eq!(equal_to(&lane, 0, Cell::Value(other), &mut scratch), expected, "{first:?} against {other:?}");
            let theirs = lane_of(std::slice::from_ref(other));
            assert_eq!(lane.equal(0, Key::Group(&theirs, 0), &mut scratch), expected, "{first:?} against the group {other:?}");
        }
    }
}

/// Verifies: [DESIGN] (RULES.md D356) A lane of integers given one of another
/// scale, or a value of another type, turns into values, its groups kept and
/// still found; a lane of nulls first takes the type of the first value not
/// null.
#[test]
fn a_lane_widens_to_values_once() {
    let mut scratch = Vec::new();
    let lane = lane_of(&[Value::Null, exact(5, 0), exact(150, 2), Value::Char("x".into())]);
    assert!(matches!(lane.lanes[0].data, Data::Values { .. }));
    assert!(equal_to(&lane, 0, Cell::Null, &mut scratch));
    assert!(equal_to(&lane, 1, Cell::Exact(5, 0), &mut scratch));
    assert!(equal_to(&lane, 1, Cell::Exact(500, 2), &mut scratch));
    assert!(equal_to(&lane, 2, Cell::Exact(15, 1), &mut scratch));
    assert!(equal_to(&lane, 3, Cell::Text("x  "), &mut scratch));
    assert_eq!(format!("{:?}", lane.values(2)[0]), format!("{:?}", exact(150, 2)));
    let ints = lane_of(&[Value::Null, exact(7, 0)]);
    assert!(matches!(ints.lanes[0].data, Data::Ints { scale: 0 }));
    assert!(equal_to(&ints, 0, Cell::Null, &mut scratch) && !equal_to(&ints, 1, Cell::Null, &mut scratch));
}

/// Verifies: [DESIGN] (RULES.md D356) A lane kept to its first groups gives back
/// the room of the others, texts and values too, and holds the rest as they
/// were.
#[test]
fn a_lane_truncated_keeps_its_first_groups() {
    let mut scratch = Vec::new();
    let mut texts = lane_of(&[Value::Char("a".into()), Value::Char("bb".into()), Value::Char("ccc".into())]);
    texts.truncate(2);
    assert!(equal_to(&texts, 1, Cell::Text("bb"), &mut scratch));
    texts.push(Key::Values(&[Value::Char("d".into())]));
    assert!(equal_to(&texts, 2, Cell::Text("d"), &mut scratch));
    let mut held = lane_of(&[Value::Approx(1.5), exact(1, 0), Value::Char("long text".into())]);
    let before = held.bytes();
    held.truncate(1);
    assert!(held.bytes() < before);
    assert!(equal_to(&held, 0, Cell::Approx(1.5), &mut scratch));
}

/// Keys of one lane, a group each of `units` at `scale`, a null of none.
fn ints_of(units: &[Option<i64>], scale: u32) -> Keys {
    let mut keys = Keys::new(1);
    for unit in units {
        keys.push(Key::Values(&[unit.map_or(Value::Null, |u| exact(i128::from(u), scale))]));
    }
    keys
}

/// Verifies: [DESIGN] (RULES.md D1274, D356) A lane of integers finds a key
/// equal by its words exactly as by its cells. Every group of a lane of integers
/// of scale 0 and of scale 2, a null among them, is compared with every row of a
/// batch's column of integers and every group of another table's lane, of its
/// scale and of the other, and each compare agrees with that of the same value
/// given as a value, which gives no word, and with the keys' bytes. So an
/// integer equals one of another scale that is the same number, and a null
/// equals a null alone, never the zero that stands in its place. A lane whose
/// first null is its last group tells that group's null.
#[test]
fn integers_are_found_equal_by_their_words_as_by_their_cells() {
    let units = [Some(0), None, Some(100), Some(1), Some(10_000), Some(-7)];
    let mut scratch = Vec::new();
    for (mine, other) in [(0, 0), (2, 2), (0, 2), (2, 0)] {
        let (keys, theirs) = (ints_of(&units, mine), ints_of(&units, other));
        let nulls: Vec<bool> = units.iter().map(Option::is_none).collect();
        let column = Ints::new(units.iter().map(|u| u.unwrap_or(0)).collect(), other, mask_of(&nulls));
        let batch = Batch { columns: vec![Column::Ints(column)], rows: units.len() };
        for (g, r) in (0..units.len()).flat_map(|g| (0..units.len()).map(move |r| (g, r))) {
            let (held, given) = (keys.values(g), theirs.values(r));
            let expected = key_of(&held[0]) == key_of(&given[0]);
            assert_eq!(keys.equal(g, Key::Values(&given), &mut scratch), expected, "{held:?} against the value {given:?}");
            assert_eq!(keys.equal(g, Key::Row(&batch, &[0], r), &mut scratch), expected, "{held:?} against the row {given:?}");
            assert_eq!(keys.equal(g, Key::Group(&theirs, r), &mut scratch), expected, "{held:?} against the group {given:?}");
        }
    }
    let last = ints_of(&[Some(5), Some(0), None], 0);
    let zero = ints_of(&[Some(0), None], 0);
    assert!(!last.equal(2, Key::Group(&zero, 0), &mut scratch) && last.equal(2, Key::Group(&zero, 1), &mut scratch));
    assert!(last.equal(1, Key::Group(&zero, 0), &mut scratch) && !last.equal(1, Key::Group(&zero, 1), &mut scratch));
}

/// Verifies: [DESIGN] (RULES.md D1323, D1113) [X3.135-1986 §5.11 GR4] The hash
/// of a group's key of some of its lanes is the hash of those values, whichever
/// way a lane reads its own: an integer of no fraction by its word, a null among
/// them and the least integer of 64 bits; a number of two fractional digits, a
/// text and a null by their cells. So a group goes to the partition its values
/// hash to, and an integer hashes as the same number held with fractional
/// digits.
#[test]
fn a_groups_hash_of_its_lanes_is_that_of_their_values() {
    let seed = Seed::fixed(0x5EED);
    let rows = [
        vec![exact(7, 0), exact(150, 2), Value::Char("ab ".into())],
        vec![Value::Null, exact(-3, 2), Value::Null],
        vec![exact(i128::from(i64::MIN), 0), Value::Null, Value::Char(String::new().into())],
        vec![exact(70, 0), exact(700, 2), Value::Char("ab".into())],
    ];
    let mut keys = Keys::new(3);
    for row in &rows {
        keys.push(Key::Values(row));
    }
    for (g, row) in rows.iter().enumerate() {
        for lanes in [&[0_usize][..], &[1], &[0, 1], &[2, 0], &[0, 1, 2]] {
            let values: Vec<Value> = lanes.iter().map(|&at| row[at].clone()).collect();
            assert_eq!(keys.hash_of(g, lanes, &seed), crate::exec::table::hash_values(&seed, &values), "group {g} by {lanes:?}");
        }
    }
    assert_eq!(keys.hash_of(0, &[0], &seed), keys.hash_of(3, &[1], &seed));
    assert_ne!(keys.hash_of(0, &[0], &seed), keys.hash_of(3, &[0], &seed));
}

/// Texts around the twelve octets a row's words hold whole, with and
/// without trailing spaces, a null among them.
fn texts_tried() -> Vec<Option<&'static str>> {
    vec![
        Some(""),
        Some(" "),
        Some("ab"),
        Some("ab   "),
        Some("abcdefghijkl"),
        Some("abcdefghijkl "),
        Some("abcdefghijkX"),
        Some("abcdefghijklm"),
        Some("abcdefghijklm   "),
        Some("abcdefghijklX"),
        Some("abcdXfghijklm"),
        Some("é long text past twelve"),
        None,
    ]
}

/// Keys of one lane of the texts of `texts`, compared `unpadded` or not.
fn texts_of(texts: &[Option<&str>], unpadded: bool) -> Keys {
    let mut keys = Keys::new(1);
    keys.lanes[0].unpadded = unpadded;
    keys.reformed();
    for text in texts {
        keys.push(Key::Values(&[text.map_or(Value::Null, |t| Value::Char(t.into()))]));
    }
    keys
}

/// Whether two texts, or nulls, are equal, by every octet if
/// `unpadded`, else without their trailing spaces.
fn texts_equal(pair: (Option<&str>, Option<&str>), unpadded: bool) -> bool {
    match pair {
        (None, None) => true,
        (Some(a), Some(b)) if unpadded => a == b,
        (Some(a), Some(b)) => a.trim_end_matches(' ') == b.trim_end_matches(' '),
        _ => false,
    }
}

/// The keys of `keys` copied into a table of their own, or, if `share`,
/// their texts' chunks shared and then copied out of them, so the rows
/// tell where their own texts lie.
fn moved_of(keys: &Keys, unpadded: bool, share: bool) -> Keys {
    let all: Vec<u32> = (0..u32::try_from(keys.len()).unwrap()).collect();
    let mut into = Keys::new(1);
    into.lanes[0].unpadded = unpadded;
    into.extend(keys, &all, share);
    if share {
        into.settle(&|_, _| None);
    }
    into
}

/// A batch of one column of the texts `tried`.
fn batch_of(tried: &[Option<&str>]) -> Batch {
    let text: String = tried.iter().map(|t| t.unwrap_or("")).collect();
    let ends = tried.iter().scan(0, |end, t| {
        *end += t.unwrap_or("").len();
        Some(*end)
    });
    let nulls: Vec<bool> = tried.iter().map(Option::is_none).collect();
    let column = Texts::new(text, ends.collect(), mask_of(&nulls));
    Batch { columns: vec![Column::Texts(column)], rows: tried.len() }
}

/// Verifies: [DESIGN] (RULES.md D3900, D1183) [X3.135-1986 §5.11 GR5] Texts
/// are equal as they compare, padded without their trailing spaces and
/// unpadded by every octet, whichever way a key is compared: by the words of
/// two rows of one form, the twelve octets they hold whole and the octets
/// past them read, by the words of one lane against a group's of the same
/// form beside a lane of values, by its words against a batch's text, and by
/// its cell against a value or a group whose lane holds values. Texts of
/// twelve octets or fewer and longer ones that differ in their first twelve,
/// in the thirteenth, and in their trailing spaces alone, the empty text and
/// a null, are tried in each pair, so each condition of the compare of
/// words, of lengths and of octets past twelve decides the answer alone.
/// Rows copied from another table, or whose shared texts were copied out,
/// compare as the rows they were copied of, each read where its own row
/// says its text lies.
#[test]
fn texts_compare_by_their_words_and_their_octets() {
    let tried = texts_tried();
    let mut scratch = Vec::new();
    for unpadded in [false, true] {
        let keys = texts_of(&tried, unpadded);
        // Beside a lane of values, a row is compared a lane at a time, the
        // texts by their own words.
        let mut paired = Keys::new(2);
        paired.lanes[0].unpadded = unpadded;
        paired.reformed();
        for text in &tried {
            paired.push(Key::Values(&[text.map_or(Value::Null, |t| Value::Char(t.into())), exact(i128::MAX, 0)]));
        }
        let mut widened = texts_of(&tried, unpadded);
        widened.push(Key::Values(&[exact(1, 0)]));
        assert!(matches!(widened.lanes[0].data, Data::Values { .. }));
        let (copied, shared) = (moved_of(&keys, unpadded, false), moved_of(&keys, unpadded, true));
        let batch = batch_of(&tried);
        for (g, mine) in tried.iter().enumerate() {
            for (i, theirs) in tried.iter().enumerate() {
                let expected = texts_equal((*mine, *theirs), unpadded);
                let case = format!("{mine:?} against {theirs:?}, unpadded {unpadded}");
                assert_eq!(keys.equal(g, Key::Group(&keys, i), &mut scratch), expected, "rows: {case}");
                assert_eq!(copied.equal(g, Key::Group(&keys, i), &mut scratch), expected, "copied rows: {case}");
                assert_eq!(shared.equal(g, Key::Group(&copied, i), &mut scratch), expected, "rows copied out: {case}");
                assert_eq!(paired.equal(g, Key::Group(&paired, i), &mut scratch), expected, "lanes: {case}");
                assert_eq!(keys.equal(g, Key::Row(&batch, &[0], i), &mut scratch), expected, "batch: {case}");
                assert_eq!(keys.equal(g, Key::Group(&widened, i), &mut scratch), expected, "values: {case}");
                assert_eq!(widened.equal(g, Key::Group(&keys, i), &mut scratch), expected, "of values: {case}");
                let given = widened.values(i);
                assert_eq!(keys.equal(g, Key::Values(&given), &mut scratch), expected, "a value: {case}");
            }
        }
    }
}

/// Verifies: [DESIGN] (RULES.md D3900) A key of several lanes is one row of
/// words, laid out again as a lane takes its type or turns into values, each
/// other lane's words kept; and keys moved by rows, appended and gathered,
/// hold every group's values and compare as they did. A lane of nulls alone
/// has no words, and one that takes a type after its nulls holds them still.
#[test]
fn rows_are_laid_out_again_as_lanes_take_their_types() {
    let rows = [
        vec![Value::Null, exact(1, 0), Value::Char("first text past twelve".into()), Value::Approx(-0.0)],
        vec![Value::Null, exact(2, 0), Value::Char("x".into()), Value::Approx(2.5)],
        vec![instant(60, 0), exact(3, 0), Value::Null, Value::Bool(true)],
        vec![instant(60, 120), exact(4, 0), Value::Char("x ".into()), Value::Null],
    ];
    let mut keys = Keys::new(4);
    for row in &rows {
        keys.push(Key::Values(row));
    }
    assert!(matches!(keys.lanes[3].data, Data::Values { .. }), "a number then a truth value");
    let mut scratch = Vec::new();
    for (g, row) in rows.iter().enumerate() {
        assert_eq!(format!("{:?}", keys.values(g)), format!("{row:?}"), "group {g} as given");
        assert!(keys.equal(g, Key::Values(row), &mut scratch));
    }
    let places = [3_u32, 1, 0, 2, 1];
    let mut moved = Keys::new(4);
    moved.extend(&keys, &places, false);
    let mut again = Keys::new(4);
    again.extend(&keys, &[0, 1, 2, 3], false);
    let gathered = again.gathered(&places);
    for (n, &i) in places.iter().enumerate() {
        let i = usize::try_from(i).unwrap();
        assert_eq!(format!("{:?}", moved.values(n)), format!("{:?}", rows[i]), "appended {n}");
        assert_eq!(format!("{:?}", gathered.values(n)), format!("{:?}", rows[i]), "gathered {n}");
        assert!(gathered.equal(n, Key::Group(&moved, n), &mut scratch), "gathered {n} as appended");
        for j in 0..rows.len() {
            assert_eq!(moved.equal(n, Key::Group(&keys, j), &mut scratch), i == j, "appended {n} against group {j}");
        }
    }
    assert!(keys.equal(3, Key::Values(&[instant(60, 0), exact(4, 0), Value::Char("x".into()), Value::Null]), &mut scratch));
}
