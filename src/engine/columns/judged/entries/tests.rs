//! Unit tests of a LIKE judged of a dictionary's entries once each
//! (`entries.rs`, RULES.md D1253).

use super::super::super::Fields;
use super::*;
use crate::kernels::Portable;
use crate::value::{DataType, LikePattern, Value};

const TEXT: DataType = DataType::varying(100);

/// The rows of the chunk, and its entries.
const ROWS: u32 = 400;
const ENTRIES: u32 = 40;

/// The text of row `n`, one of `ENTRIES` web addresses, null every 13th.
fn text(n: u32) -> Value {
    if n % 13 == 5 {
        return Value::Null;
    }
    let e = n.wrapping_mul(7) % ENTRIES;
    Value::Char(format!("http://site{e}.example/{}/p", ["red", "green", "blue"][index(e % 3)]).into())
}

/// The bytes of a chunk of `ROWS` rows of `text`.
fn written() -> Vec<u8> {
    let fields = Fields::of(&TEXT, (0..ROWS).map(text)).unwrap();
    fields.chunk(&TEXT, 0, (fields.len(), true)).unwrap()
}

/// The text of row `n` of a chunk of four of `text`'s entries, in an
/// order of their own, so that whether a dictionary's entries are in the
/// order first read or in order, its codes name entries the pattern
/// `%green%` keeps other than the same codes of `text`'s chunk do.
fn few(n: u32) -> Value {
    let e = [38, 39, 37, 36][index(n % 4)];
    Value::Char(format!("http://site{e}.example/{}/p", ["red", "green", "blue"][index(e % 3)]).into())
}

/// `LIKE pattern`, or NOT LIKE if `not`.
fn like(pattern: &str, not: bool) -> Liked {
    Liked::of(&LikePattern::new(pattern, None).unwrap(), not).unwrap()
}

/// The rows of `these`, places from `from`, whose text `like` keeps, as
/// each alone is matched.
fn alone(like: &Liked, from: u32, these: &[u32]) -> Vec<u32> {
    let keeps = |r: &u32| if let Value::Char(s) = text(from.saturating_add(*r)) { like.keeps(s.as_bytes()) } else { false };
    these.iter().copied().filter(keeps).collect()
}

/// The rows of `these`, places from `from`, that `like` keeps of `chunk`
/// judged by its entries gathered, pushed after what was held.
fn by_entries(chunk: &Chunk<'_>, like: &Liked, from: u32, these: &[u32]) -> Vec<u32> {
    let mut gathered = Gathered::default();
    assert!(gathered.take(chunk, (0, from), these), "gathered");
    let mut out = vec![7];
    gathered.judge((like, &Portable), &mut out);
    assert_eq!(out.first(), Some(&7), "what was held stays");
    out.split_off(1)
}

/// Verifies: [X3.135-1986 §5.14 GR4, GR5] (RULES.md D1253, D1356) a LIKE
/// and a NOT LIKE judged of a dictionary's entries once each keep the rows
/// whose text the predicate is true of, as each row's text matched alone
/// keeps them, and no null: of a piece between two `%`s, searched for in
/// the entries as one arena, of two pieces, of a first piece and of a
/// last, matched an entry at a time, and of `%` alone; of every row, of
/// every other, and of rows from a place past the chunk's first.
#[test]
fn a_dictionarys_entries_are_judged_once_each() {
    let bytes = written();
    let chunk = Chunk::parse(&bytes).unwrap();
    assert!(matches!(chunk.body, Body::Dictionary { .. }), "a dictionary");
    let every: Vec<u32> = (0..ROWS).collect();
    let other: Vec<u32> = (0..ROWS).step_by(2).collect();
    let later: Vec<u32> = (0..300).collect();
    let patterns = ["%green%", "%site1%e/%", "http://site3%", "%blue/p", "%", "%nothing%"];
    for (pattern, not) in patterns.into_iter().flat_map(|p| [(p, false), (p, true)]) {
        let like = like(pattern, not);
        assert_eq!(by_entries(&chunk, &like, 0, &every), alone(&like, 0, &every), "{pattern:?}, NOT {not}");
        assert_eq!(by_entries(&chunk, &like, 0, &other), alone(&like, 0, &other), "{pattern:?}, NOT {not}, every other row");
        assert_eq!(by_entries(&chunk, &like, 100, &later), alone(&like, 100, &later), "{pattern:?}, NOT {not}, from row 100");
    }
    assert!(!alone(&like("%green%", false), 0, &every).is_empty() && !alone(&like("%green%", true), 0, &every).is_empty());
}

/// Verifies: [DESIGN] RULES.md D1356: the entries of a run's chunks are
/// gathered and searched at once, each row kept by its own chunk's
/// entry, in the order the rows were gathered, and judging empties what
/// was gathered; the rows asked of chunks gathered are counted, nulls
/// among them, until they are judged.
#[test]
fn a_runs_dictionaries_are_gathered_and_searched_at_once() {
    let bytes = written();
    let chunk = Chunk::parse(&bytes).unwrap();
    // The next chunk's rows hold texts of the first's few entries alone,
    // so its codes name other entries than the same codes of the first.
    let later = Fields::of(&TEXT, (0..ROWS).map(few)).unwrap();
    let later_bytes = later.chunk(&TEXT, 0, (later.len(), true)).unwrap();
    let next_chunk = Chunk::parse(&later_bytes).unwrap();
    let like = like("%green%", false);
    let every: Vec<u32> = (0..ROWS).collect();
    let next: Vec<u32> = (ROWS..ROWS * 2).collect();
    let mut gathered = Gathered::default();
    assert!(gathered.take(&chunk, (0, 0), &every));
    assert!(gathered.take(&next_chunk, (ROWS, 0), &next), "the next chunk, its first row past the first's");
    assert_eq!(gathered.asked(), usize::try_from(ROWS * 2).unwrap());
    let mut out = Vec::new();
    gathered.judge((&like, &Portable), &mut out);
    let mut expected = alone(&like, 0, &every);
    let few_kept = |r: &u32| if let Value::Char(s) = few(*r) { like.keeps(s.as_bytes()) } else { false };
    expected.extend(every.iter().filter(|r| few_kept(r)).map(|r| r.saturating_add(ROWS)));
    assert_eq!(out, expected, "each row by its chunk's entry, in order");
    assert_eq!(gathered.asked(), 0, "emptied");
    gathered.judge((&like, &Portable), &mut out);
    assert_eq!(out, expected, "nothing judged twice");
}

/// Verifies: [DESIGN] RULES.md D1253, D1356: the entries are gathered
/// only where the rows asked of the chunk are enough. Of fewer rows
/// nothing is gathered, and the rows are matched a row at a time; so of
/// a chunk not a dictionary. A dictionary whose entries do not lie one
/// after another within its octets is not gathered, and neither is it
/// judged a row at a time, so its rows are all kept and decoding raises
/// what is malformed.
#[test]
fn a_dictionary_of_more_entries_than_rows_asked_is_not_judged_by_them() {
    let bytes = written();
    let chunk = Chunk::parse(&bytes).unwrap();
    let like = like("%green%", false);
    let needed = usize::try_from(ENTRIES).unwrap().div_ceil(ROWS_FOR_ENTRIES);
    let (as_many, fewer): (Vec<u32>, Vec<u32>) =
        ((0..u32::try_from(needed).unwrap()).collect(), (0..u32::try_from(needed - 1).unwrap()).collect());
    let mut gathered = Gathered::default();
    assert!(!gathered.take(&chunk, (0, 0), &fewer), "fewer rows than entries");
    assert_eq!(gathered.asked(), 0, "nothing gathered");
    assert!(gathered.take(&chunk, (0, 0), &as_many), "enough rows");
    let addresses = Fields::of(&TEXT, (0..300_u32).map(|k| Value::Char(format!("customer{k}@mail{}.example.com", k % 7).into()))).unwrap();
    let coded = addresses.chunk(&TEXT, 0, (addresses.len(), true)).unwrap();
    let not_one = Chunk::parse(&coded).unwrap();
    assert!(!matches!(not_one.body, Body::Dictionary { .. }));
    let mut other = Gathered::default();
    assert!(!other.take(&not_one, (0, 0), &as_many), "not a dictionary");
    // The end of the first entry, past every other: the word after the
    // chunk's kind, count and nulls, the dictionary's bits and its count
    // of entries, and the first entry's start.
    let first_end = 1 + 4 + usize::try_from(ROWS).unwrap().div_ceil(8) + 1 + 4 + 4;
    let mut broken = bytes.clone();
    broken[first_end..first_end.saturating_add(4)].copy_from_slice(&u32::MAX.to_le_bytes());
    let malformed = Chunk::parse(&broken).unwrap();
    let every: Vec<u32> = (0..ROWS).collect();
    assert!(!other.take(&malformed, (0, 0), &every), "entries out of order");
    let mut stepped = super::super::super::fsst::Stepped::default();
    let mut out = Vec::new();
    let a_row_at_a_time = super::super::coded::liked_of(&malformed, (0, &like, &mut stepped), (0, 0), &every, &mut out);
    assert_eq!(a_row_at_a_time, None, "nor a row at a time");
}
