//! Unit tests of column chunks (`columns.rs`).

use super::encoded::{ALP, CONSTANT, DICTIONARY, FIXED, FRAME, FSST, RUNS, VARYING};
use super::*;
use crate::value::{Decimal, Spelled};

mod pinned;
mod truncated;
mod wide;

/// The records of `fields`, a value's or none for a null each, end to end.
pub(super) fn records_of(fields: &[Option<Vec<u8>>]) -> crate::storage::lanes::Records {
    let mut records = crate::storage::lanes::Records { nulls: vec![0; fields.len().div_ceil(8)], ..Default::default() };
    for (n, field) in fields.iter().enumerate() {
        match field {
            Some(f) => records.bytes.extend_from_slice(f),
            None => records.nulls[n >> 3_u32] |= 1 << (n % 8),
        }
        records.ends.push(u32::try_from(records.bytes.len()).unwrap());
    }
    records
}

/// The records of `values`, of type `t`, each as `encode_record` writes
/// it, end to end, as a load gives a column.
pub(super) fn records(t: &DataType, values: &[Value]) -> crate::storage::lanes::Records {
    let fields: Vec<Option<Vec<u8>>> = values.iter().map(|v| (!v.is_null()).then(|| t.encode_record(v).unwrap())).collect();
    records_of(&fields)
}

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

const INTEGER: DataType = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };
const TEXT: DataType = DataType::varying(100);
const CHAR: DataType = DataType::character(20);

/// The values of the chunk of all of `values`, read back.
fn round_trip(t: &DataType, values: &[Value]) -> Vec<String> {
    let fields = Fields::of(t, values.iter().cloned()).unwrap();
    let bytes = fields.chunk(t, 0, (fields.len(), false)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    assert_eq!(chunk.len(), values.len());
    (0..chunk.len()).map(|n| chunk.value(n, t).unwrap().to_string()).collect()
}

/// Verifies: [DESIGN] RULES.md D31, column chunks: values of a type of a
/// fixed width in a record, and of one of variable width, read back as
/// written, nulls among them, each found alone; nine values, so the nulls
/// take a second byte.
#[test]
fn chunks_read_back() {
    let numbers: Vec<Value> = (0..9).map(|n| if n % 4 == 1 { Value::Null } else { int(n * 1000 - 3) }).collect();
    let expected: Vec<String> = numbers.iter().map(ToString::to_string).collect();
    assert_eq!(round_trip(&INTEGER, &numbers), expected);
    let texts: Vec<Value> = ["", "a", "bc", "", "def"].iter().map(|s| Value::Char((*s).into())).chain([Value::Null]).collect();
    assert_eq!(round_trip(&TEXT, &texts), ["", "a", "bc", "", "def", "NULL"]);
    let fields = Fields::of(&TEXT, texts.into_iter()).unwrap();
    let bytes = fields.chunk(&TEXT, 0, (fields.len(), false)).unwrap();
    assert!(Chunk::parse(&bytes).unwrap().value(5, &TEXT).unwrap().is_null(), "a null is null, not empty");
    assert_eq!(bytes.first(), Some(&VARYING));
    let fixed = Fields::of(&INTEGER, [int(1)].into_iter()).unwrap().chunk(&INTEGER, 0, (1, false)).unwrap();
    assert_eq!(fixed.first(), Some(&FIXED));
}

/// Verifies: [DESIGN] RULES.md D31, column chunks: as many values fit a
/// chunk as its capacity holds, from where asked, and at least one, so a
/// value longer than a chunk has one of its own; a chunk of a part of the
/// values holds that part.
#[test]
fn values_fit_their_chunks() {
    let fields = Fields::of(&INTEGER, (0..100).map(int)).unwrap();
    let width = INTEGER.kind().record_width(&INTEGER).unwrap();
    let capacity = HEADER + WORD + 2 + 10 * width;
    assert_eq!(fields.fitting(&INTEGER, 0, (capacity, false)), 10);
    assert_eq!(fields.fitting(&INTEGER, 95, (capacity, false)), 5, "the rest");
    let chunk = fields.chunk(&INTEGER, 20, (10, false)).unwrap();
    assert!(chunk.len() <= capacity);
    assert_eq!(Chunk::parse(&chunk).unwrap().value(0, &INTEGER).unwrap().to_string(), "20");
    let long = Fields::of(&TEXT, [Value::Char("x".repeat(90).into()), Value::Char("y".into())].into_iter()).unwrap();
    assert_eq!(long.fitting(&TEXT, 0, (16, false)), 1, "at least one");
    assert!(!long.is_empty());
}

/// Verifies: [DESIGN] RULES.md D31, column chunks: bytes that are not a
/// chunk are refused with SQLCODE -916: empty, of another kind, too short
/// for their count, nulls or values; and a value past the end is.
#[test]
fn malformed_chunks_are_refused() {
    let code = |bytes: &[u8]| Chunk::parse(bytes).err().map(|e| e.code);
    assert_eq!(code(b""), Some(Code::Corrupt));
    assert_eq!(code(&[9, 1, 0, 0, 0, 0]), Some(Code::Corrupt), "another kind");
    assert_eq!(code(&[FIXED, 1, 0]), Some(Code::Corrupt), "no count");
    assert_eq!(code(&[FIXED, 9, 0, 0, 0]), Some(Code::Corrupt), "no nulls");
    assert_eq!(code(&[FIXED, 1, 0, 0, 0, 0, 8, 0, 0, 0, 1]), Some(Code::Corrupt), "a value too short");
    assert_eq!(code(&[VARYING, 1, 0, 0, 0, 0, 0, 0]), Some(Code::Corrupt), "offsets too short");
    assert_eq!(code(&[DICTIONARY, 1, 0, 0, 0, 0, 17, 1, 0, 0, 0]), Some(Code::Corrupt), "codes wider than 16 bits");
    let bytes = Fields::of(&INTEGER, [int(1)].into_iter()).unwrap().chunk(&INTEGER, 0, (1, false)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    assert!(!chunk.is_empty());
    assert_eq!(chunk.value(1, &INTEGER).err().map(|e| e.code), Some(Code::Corrupt));
}

/// The kind and length of the chunk of all of `values`, compressed, and the
/// values read back.
fn compressed(t: &DataType, values: &[Value]) -> (u8, usize, Vec<String>) {
    let fields = Fields::of(t, values.iter().cloned()).unwrap();
    let bytes = fields.alone(t, 0, (fields.len(), true)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    let back = (0..chunk.len()).map(|n| chunk.value(n, t).unwrap().to_string()).collect();
    (bytes[0], bytes.len(), back)
}

/// Verifies: [DESIGN] RULES.md D31, compressed chunks: the values a chunk
/// holds are written in the encoding that takes fewest bytes, and read
/// back as written, nulls among them: one value throughout, a constant;
/// numbers near one another, a frame of reference, each in the bits their
/// span needs; few texts, a dictionary, each code in the bits its
/// entries need, of more than 256 entries too; values every one apart
/// with no part alike, and numbers whose span needs 64 bits, as they are;
/// and more values fit a page compressed.
#[test]
fn chunks_are_compressed() {
    let check = |t: &DataType, values: Vec<Value>, kind: u8| {
        let (found, len, back) = compressed(t, &values);
        assert_eq!(found, kind, "{values:?}");
        assert_eq!(back, values.iter().map(ToString::to_string).collect::<Vec<_>>());
        len
    };
    let same: Vec<Value> = (0..100_i128).map(|n| if n % 9 == 0_i128 { Value::Null } else { int(42) }).collect();
    assert!(check(&INTEGER, same, CONSTANT) < 40);
    let near: Vec<Value> = (0..100).map(|n| int(1_000_000 + n * 2)).chain([Value::Null]).collect();
    assert!(check(&INTEGER, near, FRAME) < 140, "a byte each");
    let wider: Vec<Value> = (0..100).map(|n| int(-5000 + n * 100)).collect();
    check(&INTEGER, wider, FRAME);
    let few: Vec<Value> = (0..300).map(|n| Value::Char(["red", "green", "blue"][n % 3].into())).collect();
    assert!(check(&TEXT, few, DICTIONARY) < 160, "two bits each");
    let hundreds: Vec<Value> = (0..3000_u32).map(|n| Value::Char(format!("v{}", n.checked_rem(300).unwrap()).into())).collect();
    // 3,375 bytes of codes, 300 entries' offsets and texts.
    assert!(check(&TEXT, hundreds, DICTIONARY) < 3375 + 300 * 9, "nine bits each");
    // A character each: by a table of symbols each would be a code, and a chunk a byte longer than plain.
    let apart: Vec<Value> = (b'A'..=b'r').map(|c| Value::Char(char::from(c).to_string().into())).collect();
    check(&TEXT, apart, VARYING);
    let spread: Vec<Value> = (0..50).map(|n| int(n * 10_000_000_000)).collect();
    assert!(check(&INTEGER, spread, FRAME) < 50 * 5 + 40, "39 bits each");
    let ends: Vec<Value> =
        (0..50_i128).map(|n| int(if n % 2 == 0 { -9_000_000_000_000_000_000 - n } else { 9_000_000_000_000_000_000 + n })).collect();
    check(&INTEGER, ends, FIXED);
    let many = Fields::of(&INTEGER, (0..10_000).map(|n| int(n % 200))).unwrap();
    assert!(many.fitting(&INTEGER, 0, (4096, true)) > 3 * many.fitting(&INTEGER, 0, (4096, false)), "more fit compressed");
}

/// The integers a chunk of `values`, compressed if `compress`, gives of
/// its positions `from` to `to`, and its values there as they read one at
/// a time, if it holds integers.
fn ints_of(values: &[Value], compress: bool, (from, to): (usize, usize)) -> Option<(Vec<String>, Vec<String>)> {
    let fields = Fields::of(&INTEGER, values.iter().cloned()).unwrap();
    let bytes = fields.chunk(&INTEGER, 0, (fields.len(), compress)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    let (mut units, mut nulls) = (Vec::new(), Mask::default());
    chunk.ints((from, to), (&mut units, &mut nulls))?;
    let made = units.iter().zip(&nulls.to_bools()).map(|(u, &null)| if null { "NULL".to_owned() } else { u.to_string() }).collect();
    let read = (from..to).map(|n| chunk.value(n, &INTEGER).unwrap().to_string()).collect();
    Some((made, read))
}

/// Verifies: [DESIGN] RULES.md D31, a chunk's integers: every encoding of
/// integers gives, of a range of its positions, the values read one at a
/// time give, nulls as nulls: a frame of reference whose differences take
/// 1, 2, 3, 4, 5 and 8 bytes, of negative numbers too; fixed fields; a
/// constant, and one of nulls only; a dictionary of numbers far apart,
/// whole and in part. A range past the chunk's end gives none.
#[test]
fn chunks_give_their_integers() {
    let with_nulls = |values: Vec<i128>| -> Vec<Value> {
        values.into_iter().enumerate().map(|(n, v)| if n % 7 == 3 { Value::Null } else { int(v) }).collect()
    };
    let spans: [i128; 6] = [200, 60_000, 16_000_000, 4_000_000_000, 1_000_000_000_000, 9_000_000_000_000_000_000];
    for span in spans {
        let (step, half) = (span.checked_div(40).unwrap(), span.checked_div(2).unwrap());
        let values = with_nulls((0..40_i128).map(|n| (n * 37 % 40) * step - half).collect());
        let (made, read) = ints_of(&values, true, (0, 40)).unwrap();
        assert_eq!(made, read, "a frame of span {span}");
        let (part, read_part) = ints_of(&values, true, (5, 17)).unwrap();
        assert_eq!(part, read_part, "a part of span {span}");
    }
    let fixed = with_nulls((0..20_i128).map(|n| n * 1_000_000_000_007 - 3).collect());
    let fixed_read = ints_of(&fixed, false, (0, 20)).unwrap();
    assert_eq!(fixed_read.0, fixed_read.1, "fixed fields");
    let constant = with_nulls(vec![42; 30]);
    let constant_read = ints_of(&constant, true, (0, 30)).unwrap();
    assert_eq!(constant_read.0, constant_read.1, "a constant");
    let nulls = vec![Value::Null; 12];
    let nulls_read = ints_of(&nulls, true, (0, 12)).unwrap();
    assert_eq!(nulls_read.0, nulls_read.1, "nulls only");
    let few = with_nulls((0..300_i128).map(|n| [5, 900_000_000_000, -7][usize::try_from(n % 3).unwrap()]).collect());
    let few_read = ints_of(&few, true, (0, 300)).unwrap();
    assert_eq!(few_read.0, few_read.1, "a dictionary");
    let few_part = ints_of(&few, true, (7, 211)).unwrap();
    assert_eq!(few_part.0, few_part.1, "a dictionary, a part");
    assert_eq!(ints_of(&fixed, false, (0, 21)), None, "past the end");
}

/// The texts a chunk of `values` of `t`, compressed, gives of its rows
/// `asked`, gathered as a run's (`texts.rs`), whether they are codes of
/// entries, and its values there as they read one at a time, if it holds
/// text.
fn gathered_of(t: &DataType, values: &[Value], asked: texts::Asked<'_>) -> Option<(Vec<String>, Vec<String>, bool)> {
    let fields = Fields::of(t, values.iter().cloned()).unwrap();
    let bytes = fields.alone(t, 0, (fields.len(), true)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    let places: Vec<usize> = match asked {
        texts::Asked::Run(from, to) => (from..to).collect(),
        texts::Asked::At(places) => places.to_vec(),
    };
    let mut into = texts::Gathered::with_room(places.len(), 0);
    chunk.gather(asked, padding(t)?, &mut into)?;
    let texts = into.finish(&crate::kernels::Portable)?;
    let made = (0..texts.len()).map(|n| texts.get(n).map_or_else(|| "NULL".to_owned(), str::to_owned)).collect();
    let read = places.iter().map(|&n| chunk.value(n, t).unwrap().to_string()).collect();
    Some((made, read, texts.coded.is_some()))
}

/// As `gathered_of`, of the positions `from` to `to`.
fn texts_of(t: &DataType, values: &[Value], (from, to): (usize, usize)) -> Option<(Vec<String>, Vec<String>)> {
    gathered_of(t, values, texts::Asked::Run(from, to)).map(|(made, read, _)| (made, read))
}

/// Verifies: [DESIGN] RULES.md D31, D1131 [X3.135-1986 §8.7 GR7b], a
/// chunk's texts: every encoding of strings gives, of a range of its
/// positions, the values read one at a time give, nulls as nulls: of
/// varying fields, some not ASCII, some empty, some with a trailing space,
/// judged UTF-8 once for the range; a dictionary; a constant; of VARCHAR
/// as written, of CHARACTER padded to its length. Of an empty range it
/// gives no text; of integers none, nor past its end.
#[test]
fn chunks_give_their_texts() {
    let varying: Vec<Value> = (0..30_u32)
        .map(|n| {
            if n % 7 == 2 {
                Value::Null
            } else {
                Value::Char(
                    (["", "é", "a ", "text"][usize::try_from(n % 4).unwrap()].repeat(usize::try_from(n % 3 + 1).unwrap()) + &n.to_string())
                        .into(),
                )
            }
        })
        .collect();
    let few: Vec<Value> =
        (0..300).map(|n| if n % 11 == 0 { Value::Null } else { Value::Char(["red", "grün", "blue"][n % 3].into()) }).collect();
    let constant: Vec<Value> = (0_u32..20_u32).map(|n| if n % 5 == 0 { Value::Null } else { Value::Char("same".into()) }).collect();
    for (values, kind) in [(&varying, "varying"), (&few, "a dictionary"), (&constant, "a constant")] {
        for t in [TEXT, CHAR] {
            let whole = texts_of(&t, values, (0, values.len())).unwrap();
            assert_eq!(whole.0, whole.1, "{kind} of {t:?}");
            let part = texts_of(&t, values, (3, 11)).unwrap();
            assert_eq!(part.0, part.1, "{kind} of {t:?}, a part");
        }
    }
    assert_eq!(texts_of(&CHAR, &varying, (5, 5)).unwrap().0, Vec::<String>::new(), "an empty range");
    let padded = texts_of(&CHAR, &few, (1, 2)).unwrap();
    assert_eq!(padded.0, [format!("grün{}", " ".repeat(16))], "padded by characters, not bytes");
    let numbers: Vec<Value> = (0_i128..10_i128).map(int).collect();
    assert_eq!(texts_of(&INTEGER, &numbers, (0, 10)), None, "integers");
    assert_eq!(texts_of(&TEXT, &constant, (0, 21)), None, "past the end");
}

/// Verifies: [DESIGN] RULES.md D31, D1316, a dictionary's codes: a chunk
/// of few strings, some not ASCII, nulls among them, gives of any of
/// its positions, all or some, entries and each row's entry, which read
/// as the values one at a time; a chunk of varying fields gives its
/// texts with no codes, and a position past the end gives none.
#[test]
fn chunks_give_their_codes() {
    let few: Vec<Value> =
        (0_usize..300_usize).map(|n| if n % 11 == 0 { Value::Null } else { Value::Char(["red", "grün", "blue"][n % 3].into()) }).collect();
    let all: Vec<usize> = (0..300).collect();
    let (made, read, coded) = gathered_of(&TEXT, &few, texts::Asked::At(&all)).unwrap();
    assert_eq!((made, coded), (read, true), "all");
    let (made_padded, read_padded, coded_padded) = gathered_of(&CHAR, &few, texts::Asked::At(&all)).unwrap();
    assert_eq!((made_padded, coded_padded), (read_padded, true), "all, of CHARACTER, padded");
    let some = [0_usize, 7, 11, 150, 299];
    let (made_some, read_some, coded_some) = gathered_of(&TEXT, &few, texts::Asked::At(&some)).unwrap();
    assert_eq!((made_some, coded_some), (read_some, true), "some");
    let varying: Vec<Value> = (0_u32..30_u32).map(|n| Value::Char(format!("value {n}").into())).collect();
    let (made_varying, read_varying, coded_varying) = gathered_of(&TEXT, &varying, texts::Asked::At(&[0, 1])).unwrap();
    assert_eq!((made_varying, coded_varying), (read_varying, false), "varying fields");
    assert_eq!(gathered_of(&TEXT, &few, texts::Asked::At(&[300])), None, "past the end");
}

/// Verifies: [DESIGN] RULES.md D31, runs of one value: a sorted column of
/// few values, a null leading and nulls among them, is written as runs,
/// in fewer bytes than a frame of reference, and reads back as written,
/// one at a time and of any range of its positions; a run's bytes cut
/// short, or of differences wider than 64 bits, are refused with SQLCODE
/// -916.
#[test]
fn sorted_chunks_are_runs() {
    let sorted: Vec<Value> = [Value::Null]
        .into_iter()
        .chain((0..2000_i128).map(|n| if n % 97 == 5 { Value::Null } else { int(n.checked_div(250).unwrap() * 1000 - 3000) }))
        .collect();
    let (kind, len, back) = compressed(&INTEGER, &sorted);
    assert_eq!(kind, RUNS);
    assert!(len < 400, "8 runs and nulls, not 2,001 values: {len}");
    assert_eq!(back, sorted.iter().map(ToString::to_string).collect::<Vec<_>>());
    for range in [(0, 2001), (0, 1), (249, 252), (1700, 2001), (7, 7)] {
        let (made, read) = ints_of(&sorted, true, range).unwrap();
        assert_eq!(made, read, "{range:?}");
    }
    assert_eq!(ints_of(&sorted, true, (0, 2002)), None, "past the end");
    let fields = Fields::of(&INTEGER, sorted.iter().cloned()).unwrap();
    let bytes = fields.chunk(&INTEGER, 0, (fields.len(), true)).unwrap();
    let code = |b: &[u8]| Chunk::parse(b).err().map(|e| e.code);
    assert_eq!(code(&bytes[..bytes.len().saturating_sub(1)]), Some(Code::Corrupt), "cut short");
    let at = HEADER.saturating_add(nulls_len(fields.len())).saturating_add(WORD).saturating_add(8);
    let mut wide = bytes.clone();
    wide[at] = 65;
    assert_eq!(code(&wide), Some(Code::Corrupt), "wider than 64 bits");
}

const DOUBLE: DataType = DataType::Approximate { precision: 53, spelled: Spelled::DoublePrecision };

/// Verifies: [DESIGN] RULES.md D31, ALP: approximate numbers of two
/// decimal digits, nulls among them, are written as decimals in about the
/// bits their digits need, and read back bit for bit; those that are not
/// such decimals, -0 and a third among them, are kept as they are, and a
/// range of them read at once gives what each read alone gives; values of
/// no decimal at all are written otherwise.
#[test]
fn approximate_numbers_are_decimals() {
    let bits = |values: &[Value]| -> Vec<String> {
        values.iter().map(|v| if let Value::Approx(f) = v { format!("{:x}", f.to_bits()) } else { v.to_string() }).collect()
    };
    let check = |values: Vec<Value>| {
        let fields = Fields::of(&DOUBLE, values.iter().cloned()).unwrap();
        let bytes = fields.chunk(&DOUBLE, 0, (fields.len(), true)).unwrap();
        let chunk = Chunk::parse(&bytes).unwrap();
        let back: Vec<Value> = (0..chunk.len()).map(|n| chunk.value(n, &DOUBLE).unwrap()).collect();
        assert_eq!(bits(&back), bits(&values));
        // Of every range, a run at a time, as a value at a time.
        for (from, to) in [(0, chunk.len()), (1, chunk.len().saturating_sub(1)), (2, 3)] {
            let (mut words, mut nulls) = (Vec::new(), Mask::default());
            chunk.ints((from, to), (&mut words, &mut nulls)).unwrap();
            let made: Vec<Value> = words
                .iter()
                .zip(&nulls.to_bools())
                .map(|(&w, &null)| if null { Value::Null } else { Value::Approx(f64::from_bits(u64::from_le_bytes(w.to_le_bytes()))) })
                .collect();
            assert_eq!(bits(&made), bits(&values[from..to]), "{from} to {to}");
        }
        (bytes[0], bytes.len())
    };
    let prices: Vec<Value> = (0_i32..1000_i32)
        .map(|n| {
            if n % 50_i32 == 7_i32 {
                Value::Null
            } else {
                Value::Approx(f64::from(n.checked_mul(37).unwrap().checked_rem(10_000).unwrap()) / 100.0)
            }
        })
        .collect();
    let (kind, len) = check(prices);
    assert_eq!(kind, ALP);
    assert!(len < 1000 * 2 + 200, "14 bits each, not 8 bytes: {len}");
    let mut odd = vec![Value::Approx(-0.0), Value::Approx(1.0 / 3.0), Value::Approx(f64::MAX)];
    odd.extend((0_i32..200_i32).map(|n| Value::Approx(f64::from(n) / 4.0)));
    let (odd_kind, _) = check(odd);
    assert_eq!(odd_kind, ALP, "three exceptions");
    let thirds: Vec<Value> = (1_i32..100_i32).map(|n| Value::Approx(1.0 / f64::from(n.checked_mul(3).unwrap()))).collect();
    assert_ne!(check(thirds).0, ALP, "no decimals");
}

/// The zone of the one chunk made of all of `fields`, holding the table
/// its texts were coded by, as its group's would (RULES.md D1342).
pub(super) fn zone_of(fields: &Fields<'_>) -> group::Zone {
    let run = group::Run::whole(0, u32::try_from(fields.len()).unwrap(), crate::disk::pager::PageId(1));
    group::Zone { run, nulls: 0, bounds: None, parts: Vec::new(), table: fields.coded_by() }
}

/// The values of `chunk`, of texts, each read alone.
fn texts_back(chunk: &Chunk<'_>) -> Vec<String> {
    (0..chunk.len()).map(|n| chunk.value(n, &TEXT).unwrap().to_string()).collect()
}

/// Verifies: [DESIGN] RULES.md D31, D1342, FSST: VARCHAR texts alike in
/// their parts, nulls among them, are written as codes of a table of
/// their common parts, in fewer bytes than plain, the table their
/// group's and none of it in the chunk, known of the fields only once a
/// chunk is coded by it; they are read back as written by the table
/// their zone holds, one at a time and of any range at once, and refused
/// with SQLCODE -916 read with no table. The same texts as a chunk held
/// them before, with its own table of 64 symbols at most, read the same
/// with a zone's table or none. Bytes of a chunk whose own table is
/// malformed, or whose codes are, are refused with SQLCODE -916.
#[test]
fn texts_are_compressed_by_their_parts() {
    let texts: Vec<Value> = (0..300_u32)
        .map(|k| if k % 23 == 5 { Value::Null } else { Value::Char(format!("customer{k}@mail{}.example.com", k % 7).into()) })
        .collect();
    let wanted: Vec<String> = texts.iter().map(ToString::to_string).collect();
    let fields = Fields::of(&TEXT, texts.iter().cloned()).unwrap();
    let plain = fields.chunk(&TEXT, 0, (fields.len(), false)).unwrap();
    assert!(fields.coded_by().is_none(), "no chunk is coded by the table yet");
    let bytes = fields.chunk(&TEXT, 0, (fields.len(), true)).unwrap();
    assert_eq!(bytes[0], FSST);
    assert!(bytes.len() < plain.len() >> 1_u32, "{} of {}", bytes.len(), plain.len());
    let zone = zone_of(&fields);
    assert!(zone.table.is_some(), "the table a chunk was coded by");
    assert_eq!(texts_back(&Chunk::parse_of(&bytes, &zone).unwrap()), wanted);
    assert_eq!(Chunk::parse(&bytes).err().map(|e| e.code), Some(Code::Corrupt), "no table to read it by");
    for range in [(0, 300), (4, 6), (17, 260)] {
        assert_eq!(texts_of(&TEXT, &texts, range).map(|(a, b)| a == b), Some(true), "{range:?}");
    }
    let before = fields.before(&TEXT, 0, (fields.len(), true)).unwrap();
    let at = HEADER.saturating_add(nulls_len(300));
    assert!((1..=64).contains(&before[at]), "a table of its own: {} symbols", before[at]);
    assert_eq!(texts_back(&Chunk::parse(&before).unwrap()), wanted, "a chunk written before, by its own table");
    assert_eq!(texts_back(&Chunk::parse_of(&before, &zone).unwrap()), wanted, "and in a group that holds a table");
    let mut bad_table = before.clone();
    bad_table[at.saturating_add(1)] = 9;
    assert_eq!(Chunk::parse(&bad_table).err().map(|e| e.code), Some(Code::Corrupt), "a symbol of 9 bytes");
    let mut bad_codes = bytes.clone();
    let last = bad_codes.len().saturating_sub(1);
    bad_codes[last] = 255;
    let broken = Chunk::parse_of(&bad_codes, &zone).unwrap();
    assert_eq!(broken.value(299, &TEXT).err().map(|e| e.code), Some(Code::Corrupt), "an escape at the end");
}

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

/// Verifies: [DESIGN] RULES.md D31, D1171, runs of a chunk: of any range
/// of a chunk of runs, its values, each read alone, and where each run
/// ends, past a base, the last at the range's end, a run ending where the
/// value held changes, a null continuing the run before it, a leading one
/// the first; its nulls marked; of many widths; of a constant, one run;
/// of another encoding nothing read; past the end, none.
#[test]
fn chunks_of_runs_give_their_values_and_where_each_run_ends() {
    let chunk_of = |values: &[Value]| {
        let fields = Fields::of(&INTEGER, values.iter().cloned()).unwrap();
        fields.chunk(&INTEGER, 0, (fields.len(), true)).unwrap()
    };
    let wide = |n: i128| int(n.checked_div(3).unwrap() * 1_000_003 - 7_000_000_000);
    let shapes: [Vec<Value>; 3] = [
        (0..2000_i128).map(|n| if n % 97 == 5 || n < 2 { Value::Null } else { int(n.checked_div(250).unwrap()) }).collect(),
        (0..3000_i128).map(wide).collect(),
        vec![int(7); 300],
    ];
    let kept = &mut runs::Unpacked::default();
    for values in &shapes {
        let bytes = chunk_of(values);
        let chunk = Chunk::parse(&bytes).unwrap();
        let count = values.len();
        let first = values.iter().find(|v| !v.is_null()).cloned().unwrap();
        let held: Vec<String> = values
            .iter()
            .scan(first, |last, v| {
                if !v.is_null() {
                    *last = v.clone();
                }
                Some(last.to_string())
            })
            .collect();
        for (from, to) in [(0, count), (0, 1), (1, 2), (63, 200), (249, 252), (count - 1, count), (7, 7), (130, count - 3)] {
            let (mut units, mut nulls, mut ends) = (vec![5], Mask::default(), vec![1]);
            assert_eq!(chunk.ints_ending((from, to), (&mut units, &mut nulls), (&mut ends, 10), kept), Some(true), "{from}..{to}");
            for n in from..to {
                let alone = chunk.value(n, &INTEGER).unwrap();
                assert_eq!(nulls.get(n - from), alone.is_null(), "{from}..{to}: null {n}");
                assert_eq!(int(i128::from(units[n + 1 - from])).to_string(), held[n], "{from}..{to}: value {n}");
            }
            let mut expected: Vec<usize> = (from + 1..to).filter(|&n| held[n] != held[n - 1]).map(|n| 10 + n - from).collect();
            if to > from {
                expected.push(10 + to - from);
            }
            assert_eq!(ends[1..], expected[..], "{from}..{to}");
            assert_eq!((units[0], ends[0], units.len()), (5, 1, 1 + to - from), "{from}..{to}: pushed after what was there");
        }
        let (mut units, mut nulls) = (Vec::new(), Mask::default());
        assert_eq!(chunk.ints_ending((0, count + 1), (&mut units, &mut nulls), (&mut Vec::new(), 0), kept), None, "past the end");
    }
    let framed = chunk_of(&(0..300_i128).map(int).collect::<Vec<_>>());
    let (mut units, mut ends) = (Vec::new(), Vec::new());
    let read = Chunk::parse(&framed).unwrap().ints_ending((0, 300), (&mut units, &mut Mask::default()), (&mut ends, 0), kept);
    assert_eq!((read, units.len(), ends.len()), (Some(false), 0, 0), "a frame of reference, nothing read");
}

/// Verifies: [DESIGN] RULES.md D1340 a chunk of runs gives its values at
/// positions that ascend, and whether each is null, as its values read
/// one at a time give them, a null's run the one before it; a chunk of
/// another encoding says it keeps no runs and pushes nothing; a position
/// past the end gives nothing.
#[test]
fn chunks_of_runs_give_their_values_at_positions() {
    let chunk_of = |values: &[Value]| {
        let fields = Fields::of(&INTEGER, values.iter().cloned()).unwrap();
        fields.chunk(&INTEGER, 0, (fields.len(), true)).unwrap()
    };
    let values: Vec<Value> =
        (0..2000_i128).map(|n| if n % 97 == 5 || n < 2 { Value::Null } else { int(n.checked_div(250).unwrap()) }).collect();
    let bytes = chunk_of(&values);
    let chunk = Chunk::parse(&bytes).unwrap();
    let mut unpacked = runs::Unpacked::default();
    for positions in [vec![0, 1, 2, 5, 102, 249, 250, 1999], vec![3, 1000], vec![248, 251, 499, 500, 501]] {
        let (mut units, mut nulls) = (vec![5], Mask::default());
        let span = (positions[0], positions[positions.len() - 1]);
        assert_eq!(chunk.ints_among(positions.iter().copied(), span, (&mut units, &mut nulls), &mut unpacked), Some(true), "{positions:?}");
        for (n, &p) in positions.iter().enumerate() {
            let alone = chunk.value(p, &INTEGER).unwrap();
            assert_eq!(nulls.get(n), alone.is_null(), "{positions:?}: null {p}");
            let held = p.checked_div(250).unwrap();
            assert_eq!(units[n + 1], i64::try_from(held).unwrap(), "{positions:?}: value {p}");
        }
        assert_eq!((units[0], units.len(), nulls.len()), (5, 1 + positions.len(), positions.len()), "{positions:?}");
    }
    let (mut units, mut nulls) = (Vec::new(), Mask::default());
    assert_eq!(chunk.ints_among([3, 2000].into_iter(), (3, 2000), (&mut units, &mut nulls), &mut unpacked), None, "past the end");
    let framed = chunk_of(&(0..300_i128).map(int).collect::<Vec<_>>());
    let read = Chunk::parse(&framed).unwrap().ints_among([3, 9].into_iter(), (3, 9), (&mut units, &mut nulls), &mut unpacked);
    assert_eq!((read, units.len(), nulls.len()), (Some(false), 0, 0), "a frame of reference, nothing read");
}

/// Verifies: [DESIGN] RULES.md D354 a chunk of truth values, of every
/// encoding it is written in (all alike, a constant; nulls among them; of
/// two values, fixed or a dictionary), gives as bits what its values read
/// one at a time give, of ranges on and off a byte's edge, its nulls as
/// its bitmap keeps them; and none of a chunk of integers, which are not
/// truth values.
#[test]
fn chunks_give_their_truth_values() {
    let truths =
        |pattern: &dyn Fn(usize) -> Option<bool>| -> Vec<Value> { (0..300).map(|n| pattern(n).map_or(Value::Null, Value::Bool)).collect() };
    let cases = [truths(&|_| Some(true)), truths(&|n| (n % 3 != 0).then_some(n % 2 == 0)), truths(&|n| Some(n % 7 < 3)), truths(&|_| None)];
    for (values, compress) in cases.iter().flat_map(|v| [(v, false), (v, true)]) {
        let fields = Fields::of(&DataType::Boolean, values.iter().cloned()).unwrap();
        let bytes = fields.chunk(&DataType::Boolean, 0, (fields.len(), compress)).unwrap();
        let chunk = Chunk::parse(&bytes).unwrap();
        for (from, to) in [(0, 300), (1, 299), (8, 72), (64, 65), (5, 5)] {
            let (mut bits, mut nulls) = (Mask::default(), Mask::default());
            chunk.bools((from, to), (&mut bits, &mut nulls)).unwrap();
            let made: Vec<String> =
                (0..to - from).map(|n| if nulls.get(n) { Value::Null } else { Value::Bool(bits.get(n)) }.to_string()).collect();
            let want: Vec<String> = values[from..to].iter().map(Value::to_string).collect();
            assert_eq!(made, want, "kind {}, {from} to {to}", bytes[0]);
            assert_eq!(nulls.len(), to - from, "kind {}", bytes[0]);
        }
    }
    let ints = Fields::of(&INTEGER, (0..10_i128).map(int)).unwrap();
    let bytes = ints.chunk(&INTEGER, 0, (10, false)).unwrap();
    assert_eq!(Chunk::parse(&bytes).unwrap().bools((0, 10), (&mut Mask::default(), &mut Mask::default())), None, "integers");
}

/// Verifies: [DESIGN] RULES.md D1144: a column's chunks, each sized once
/// with the plan its fitting found, are byte for byte the chunks each
/// fitting and then sizing again made: of integers in runs, of texts of
/// few values and of many, nulls among them, compressed and plain, on
/// pages too small for one chunk of all.
///
/// Decision `(n, fits)` in `fitting_planned`: the plan of the values that
/// fit, of as many as fit; of one more, the chunk would pass its page.
#[test]
fn chunks_sized_once_are_the_chunks_sized_twice() {
    let ints: Vec<Value> = (0..3000_i128)
        .map(|n| if n % 97 == 5 { Value::Null } else { int(n.checked_div(40).unwrap_or(0).saturating_add((n % 7).saturating_mul(1000))) })
        .collect();
    let few: Vec<Value> = (0..2000).map(|n| Value::Char(["alpha", "beta", "gamma"][n % 3].into())).collect();
    let many: Vec<Value> = (0..2000_usize)
        .map(|n| if n % 50 == 0 { Value::Null } else { Value::Char(format!("text {n} {}", n.saturating_mul(7919)).into()) })
        .collect();
    for (t, values) in [(&INTEGER, &ints), (&TEXT, &few), (&TEXT, &many)] {
        let fields = Fields::of(t, values.iter()).unwrap();
        for compress in [true, false] {
            let mut twice = Vec::new();
            let mut from = 0;
            while from < fields.len() {
                let count = fields.fitting(t, from, (300, compress));
                twice.push((from, count, fields.chunk(t, from, (count, compress)).unwrap()));
                from = from.saturating_add(count);
            }
            assert!(twice.len() > 2, "{t:?}: several chunks");
            assert!(twice.iter().all(|(_, count, chunk)| *count == 1 || chunk.len() <= 300), "{t:?}: each chunk fits its page");
            assert_eq!(fields.chunks(t, (300, compress)).unwrap(), twice, "{t:?} compressed {compress}");
        }
    }
}
