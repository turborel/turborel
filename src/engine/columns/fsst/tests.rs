//! Unit tests of texts coded by a table of symbols (`fsst.rs`).

use super::super::tests::records_of;
use super::decoder::BLOCK;
use super::*;
use crate::error::Code;

/// Texts alike in their parts, as `n` makes them.
fn texts(n: u32) -> Vec<String> {
    (0..n)
        .map(|k| match k % 3 {
            0 => format!("https://www.example{}.org/catalog/item-{k}.html", k % 40),
            1 => format!("customer{k}@mail{}.example.com", k % 25),
            _ => format!("Street {} of the Avenue, Springfield {}", k % 300, k % 17),
        })
        .collect()
}

/// `text` encoded by `table`, then decoded by it as written.
fn round_trip(table: &Table, text: &[u8]) -> Vec<u8> {
    let mut codes = Vec::new();
    table.encode(text, &mut codes);
    assert_eq!(codes.len(), table.encoded_len(text));
    let mut written = Vec::new();
    table.write(&mut written);
    assert_eq!(written.len(), table.bytes());
    let mut back = Vec::new();
    Symbols::read(&written).unwrap().0.decode(&codes, &mut back).unwrap();
    back
}

/// Verifies: [DESIGN] RULES.md D31, D1342, FSST. A table chosen of texts
/// alike in their parts holds more symbols than a chunk's own held, and at
/// most 255, of at most 8 bytes. It codes them in a quarter of their bytes
/// or less, and in fewer than its first 64 symbols do. Each text reads
/// back as written, by the table and by its first 64 symbols. So do texts
/// it was not chosen of, the empty one, one of characters of many bytes
/// and one of bytes no symbol begins. The same texts choose the same
/// table. A table read is written again byte for byte, in the bytes it
/// says it takes.
#[test]
fn texts_read_back_from_their_codes() {
    let all = texts(3000);
    let bytes: Vec<&[u8]> = all.iter().map(String::as_bytes).collect();
    let table = Table::chosen(&bytes);
    assert!(table.symbols.len() > MOST_OWN && table.symbols.len() <= MOST_SYMBOLS, "{} symbols", table.symbols.len());
    assert!(table.symbols.iter().all(|s| !s.is_empty() && s.len() <= LONGEST));
    let plain: usize = bytes.iter().map(|t| t.len()).sum();
    let packed: usize = bytes.iter().map(|t| table.encoded_len(t)).sum();
    assert!(packed.saturating_mul(4) < plain, "{packed} of {plain}");
    let fewer = table.cut(MOST_OWN);
    assert_eq!(fewer.symbols.len(), MOST_OWN);
    let by_fewer: usize = bytes.iter().map(|t| fewer.encoded_len(t)).sum();
    assert!(packed < by_fewer, "{packed} by every symbol, {by_fewer} by the first 64");
    for text in bytes.iter().copied().chain(["".as_bytes(), "héllo wörld ✓ 漢字".as_bytes(), &[0, 1, 254, 9]]) {
        assert_eq!(round_trip(&table, text), text);
        assert_eq!(round_trip(&fewer, text), text, "by the first 64 symbols");
    }
    assert_eq!(Table::chosen(&bytes), table, "the same table");
    let (mut written, mut again) = (Vec::new(), Vec::new());
    table.write(&mut written);
    let read = Symbols::of(&table).unwrap();
    read.write(&mut again);
    assert_eq!((again.len(), read.written()), (written.len(), table.bytes()));
    assert_eq!(again, written, "written again as it was read");
    assert_eq!(round_trip(&Table::default(), b"no symbols"), b"no symbols", "every byte escaped");
    assert!(Table::chosen(&[]).symbols.is_empty(), "of no texts");
}

/// Verifies: [DESIGN] RULES.md D1317, texts decoded through a block. The
/// texts have every count of codes from none to past three blocks, of
/// symbols of one, two and eight octets and of escaped octets in turn.
/// Decoded one after another by one decoder, each is the octets its codes
/// spell, added after what the vector held. So a symbol or an escape that
/// falls at a block's end is whole. A text refused leaves the one after
/// it right.
#[test]
fn texts_longer_than_a_block_are_decoded_whole() {
    let (symbols, _) = Symbols::read(&[3, 1, b'a', 2, b'b', b'c', 8, b'd', b'e', b'f', b'g', b'h', b'i', b'j', b'k']).unwrap();
    let spelled: [&[u8]; 4] = [b"a", b"bc", b"defghijk", b"!"];
    let mut decoder = Decoder::of(&symbols);
    let mut out = b"held".to_vec();
    for count in 0..3 * BLOCK {
        let (mut codes, mut want) = (Vec::new(), b"held".to_vec());
        for n in 0..count {
            let k = (n * 7 + count) % 4;
            if k == 3 {
                codes.extend([ESCAPE, b'!']);
            } else {
                codes.push(u8::try_from(k).unwrap());
            }
            want.extend_from_slice(spelled[k]);
        }
        out.truncate(4);
        assert_eq!(decoder.decode(&codes, &mut out), Some(()), "{count} codes");
        assert_eq!(out, want, "{count} codes");
    }
    assert!(decoder.decode(&[2, 2, 9], &mut out).is_none(), "no symbol 9");
    out.clear();
    assert_eq!((decoder.decode(&[1, 0], &mut out), out.as_slice()), (Some(()), b"bca".as_slice()), "after a text refused");
}

/// Verifies: [DESIGN] RULES.md D31, D1342, FSST. A table of a symbol
/// empty or longer than 8 bytes, or cut short of the symbols it counts,
/// is not read. One of 255 symbols, the most a count names, is read, and
/// its last code decodes. Codes ending in an escape, or of a symbol not
/// there, are not decoded.
#[test]
fn malformed_tables_and_codes_are_refused() {
    assert!(Symbols::read(&[65]).is_none(), "65 symbols counted, none there");
    let full: Vec<u8> = std::iter::once(u8::MAX).chain((0..=254_u8).flat_map(|n| [2, b'a', n])).collect();
    let (most, taken) = Symbols::read(&full).unwrap();
    assert_eq!((taken, most.written()), (full.len(), full.len()));
    let mut last = Vec::new();
    assert_eq!((most.decode(&[254, 0], &mut last), last.as_slice()), (Some(()), [b'a', 254, b'a', 0].as_slice()));
    assert!(Symbols::read(&full[..full.len() - 1]).is_none(), "its last symbol cut short");
    assert!(Symbols::read(&[1, 0]).is_none(), "empty");
    assert!(Symbols::read(&[1, 9, 1, 2, 3, 4, 5, 6, 7, 8, 9]).is_none(), "of 9 bytes");
    assert!(Symbols::read(&[2, 1, 97]).is_none(), "cut short");
    assert!(Symbols::read(&[]).is_none());
    let (symbols, len) = Symbols::read(&[1, 2, 97, 98]).unwrap();
    assert_eq!(len, 4);
    let mut out = Vec::new();
    assert_eq!(symbols.decode(&[0, ESCAPE, 99], &mut out), Some(()));
    assert_eq!(out, b"abc");
    assert!(symbols.decode(&[ESCAPE], &mut out).is_none(), "an escape at the end");
    assert!(symbols.decode(&[1], &mut out).is_none(), "no symbol 1");
}

/// Verifies: [DESIGN] RULES.md D1342, a chunk's texts read by its group's
/// table or its own. Texts coded by the group's table begin with the byte
/// that says so and hold none of the table. They are read by the table
/// given as the group's, each text and a null's none. The same texts
/// written with a table of 64 symbols in the chunk read the same by that
/// table, whether or not a group's is given. They read the same by their
/// own table given again as read before, and they take more bytes. A
/// chunk coded by its group's table with none given, or with only another
/// chunk's own, is refused with SQLCODE -916, never read by a table of no
/// symbols.
///
/// The decision `(of_group, group, own)` in `Coded::parse` is shown so.
/// The mark and a group's table read by it. The mark and none is refused.
/// No mark and an own table given read by it. No mark and none given read
/// by its own.
#[test]
fn a_chunk_is_read_by_its_groups_table_or_its_own() {
    let all = texts(600);
    let fields: Vec<Option<Vec<u8>>> = all.iter().enumerate().map(|(n, t)| (n % 9 != 4).then(|| t.clone().into_bytes())).collect();
    let records = records_of(&fields);
    let table = Table::chosen(&all.iter().map(String::as_bytes).collect::<Vec<_>>());
    assert!(table.symbols.len() > MOST_OWN, "more symbols than a chunk held: {}", table.symbols.len());
    let group = Arc::new(Symbols::of(&table).unwrap());
    let (mut marked, mut before) = (Vec::new(), Vec::new());
    encode(Cells::whole(&records), &table, &mut marked).unwrap();
    encode_own(Cells::whole(&records), &table.cut(MOST_OWN), &mut before).unwrap();
    assert_eq!((marked[0], usize::from(before[0])), (OF_GROUP, MOST_OWN));
    assert!(marked.len() < before.len(), "{} by the group's table, {} with its own", marked.len(), before.len());
    let given = Tables { group: Some(&group), own: None };
    let (new, old) = (Coded::parse(&marked, 600, given).unwrap(), Coded::parse(&before, 600, given).unwrap());
    assert!(new.shared().is_some_and(|shared| Arc::ptr_eq(shared, &group)) && new.table().is_none(), "the group's, none of its own");
    assert!(old.shared().is_none(), "its own, though the group holds one");
    let (own, taken) = old.table().unwrap();
    assert_eq!(taken, table.cut(MOST_OWN).bytes());
    let again = Coded::parse(&before, 600, Tables { group: None, own: Some((&own, taken)) }).unwrap();
    let alone = Coded::parse(&before, 600, Tables::default()).unwrap();
    for (n, field) in fields.iter().enumerate() {
        let want = field.clone().unwrap_or_default();
        let read = [new.text(n), old.text(n), again.text(n), alone.text(n)];
        assert!(read.iter().all(|text| text.as_deref() == Some(want.as_slice())), "text {n}");
    }
    for tables in [Tables::default(), Tables { group: None, own: Some((&own, taken)) }] {
        assert_eq!(Coded::parse(&marked, 600, tables).err().map(|e| e.code), Some(Code::Corrupt), "no group's table to read it by");
    }
}
