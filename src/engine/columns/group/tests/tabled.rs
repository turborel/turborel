//! Unit tests of the tables of symbols a group holds, one a column, in
//! its header (RULES.md D1342).

use std::mem::size_of;

use super::super::header::{HYBRID, LANED, TABLED};
use super::*;
use crate::engine::columns::encoded::{DICTIONARY, FSST};
use crate::engine::columns::fsst::Symbols;
use crate::engine::columns::prepared::Prepared;
use crate::engine::columns::scan::texts;
use crate::engine::columns::{HEADER, nulls_len};

const URL: DataType = DataType::varying(200);
/// A key, texts alike in their parts, and texts of three values.
const KINDS: [DataType; 3] = [INTEGER, URL, TEXT];
const ROWS: u32 = 1500;
/// Where a header's layout byte lies. It comes after its format, its first
/// and last ids, its rows and the count of the columns it is ordered by,
/// none here.
const LAYOUT: usize = 1 + 8 + 8 + 4 + 4;

/// Row `n`. It holds its number, a web address of its number with every
/// eleventh null, and one of three colors.
fn line(n: u32) -> Row {
    let address =
        if n % 11 == 3 { Value::Null } else { Value::Char(format!("https://www.example{}.org/catalog/item-{n}.html", n % 40).into()) };
    vec![int(i128::from(n)), address, Value::Char(["red", "green", "blue"][usize::try_from(n % 3).unwrap()].into())]
}

fn pages_of(pool: &BufferPool, file: FileId, pax: bool) -> Pages<'_, Plain> {
    Pages { pax, imprints: false, ..plain_pages(pool, file, 1024) }
}

/// A group of `ROWS` rows of `line`, and the rows.
fn lines(pages: &Pages<'_, Plain>) -> (Group, Vec<Row>) {
    let all: Vec<Row> = (0..ROWS).map(line).collect();
    let ids: Vec<RowId> = (1..=u64::from(ROWS)).collect();
    (Group::write(pages, &KINDS, (&ids, &all), (&[], &[], &[])).unwrap(), all)
}

/// The kind of each chunk of column `column` of `group`, and the byte
/// its values begin with.
fn kinds(group: &Group, pages: &Pages<'_, Plain>, column: usize) -> Vec<(u8, u8)> {
    let begin = |zone: &Zone| {
        let values = HEADER.saturating_add(nulls_len(usize::try_from(zone.run.rows).unwrap()));
        pages.with_run(&zone.run, |bytes| Ok((bytes[0], bytes[values]))).unwrap()
    };
    group.zones(column).unwrap().unwrap().iter().map(begin).collect()
}

/// `group`'s header written again as it is now, and read back for
/// `wanted`.
fn reread(group: &Group, pages: &Pages<'_, Plain>, wanted: Option<&[usize]>) -> Result<Group> {
    let chain = put_chain(pages, &header::encode(group, &KINDS)?, &mut Vec::new())?;
    read(pages, chain[0], &KINDS, wanted)
}

/// `group` with no table of symbols held of any column.
fn untabled(group: &Group) -> Group {
    let mut bare = group.clone();
    for zone in bare.columns.iter_mut().flatten().flatten() {
        zone.table = None;
    }
    bare
}

/// `values` as text, to compare what is read with what was written.
fn shown<T: std::fmt::Debug>(values: &[T]) -> String {
    format!("{values:?}")
}

/// Every row of `group`, read a chunk at a time with no chunk kept, as
/// text.
fn read_rows(group: &Group, pages: &Pages<'_, Plain>) -> Result<String> {
    rows(group, pages, &KINDS, &[0, 1, 2], (0, ROWS)).map(|read| shown(&read))
}

/// The addresses of `group`, read as a scan reads a run's texts, runs of
/// 512 rows, its chunks opened once and kept, as text.
fn addresses(group: &Group, pages: &Pages<'_, Plain>) -> Result<String> {
    let mut prepared = Prepared::default();
    let mut out = Vec::new();
    for from in (0..ROWS).step_by(512) {
        let run = texts(group, (pages, &mut prepared), (1, &URL), (from, from.saturating_add(512).min(ROWS)))?.unwrap();
        out.extend(run.values().iter().cloned());
    }
    Ok(shown(&out))
}

/// Verifies: [DESIGN] RULES.md D1342, a group's tables of symbols. A
/// group whose texts are coded by symbols holds their table once for the
/// column, and each chunk of the column is coded by it and holds none of
/// it. Its header's layout says tables end it, and the table ends the
/// header, written once. A column of numbers holds none. Nor does a
/// column of texts whose chunks all ended as dictionaries, though a table
/// was chosen to size them, because the writer says which columns hold
/// one after their chunks are sized.
#[test]
fn a_group_holds_a_columns_table_of_symbols_once() {
    let (pool, file) = file();
    let pages = pages_of(&pool, file, false);
    let (group, _) = lines(&pages);
    let table = Arc::clone(group.table(1).expect("the addresses' table"));
    assert!(group.table(0).is_none() && group.table(2).is_none(), "none of numbers, none of a column of dictionaries");
    assert!(kinds(&group, &pages, 1).iter().all(|&kind| kind == (FSST, 0)), "every chunk coded by the group's table");
    assert!(kinds(&group, &pages, 2).iter().all(|&(kind, _)| kind == DICTIONARY));
    assert!(group.zones(1).unwrap().unwrap().len() > 8, "many chunks, one table");
    let bytes = header::encode(&group, &KINDS).unwrap();
    assert_eq!(bytes[LAYOUT], LANED | TABLED, "lanes, then tables");
    let mut written = Vec::new();
    table.write(&mut written);
    assert_eq!((group.table_bytes(1), group.table_bytes(0), group.table_bytes(2)), (written.len(), 0, 0));
    assert!(bytes.ends_with(&written), "the table ends the header, written once");
}

/// Verifies: [DESIGN] RULES.md D1342, D1173, a group's tables of symbols
/// read back. The header read gives the symbols written, one table shared
/// by the column's chunks and none of the other columns. It gives the
/// rows as written, read a chunk alone, as a scan's runs, and as a value
/// at its place. The table is counted once in what the group takes in
/// memory. A header read without the column passes over its table and
/// holds none of it, and one read for the column alone holds it.
#[test]
fn a_header_read_back_shares_a_columns_table_among_its_chunks() {
    let (pool, file) = file();
    let pages = pages_of(&pool, file, false);
    let (group, all) = lines(&pages);
    let table = Arc::clone(group.table(1).expect("the addresses' table"));
    let back = read(&pages, group.header[0], &KINDS, None).unwrap();
    let held = back.table(1).expect("read back");
    assert!(**held == *table && !Arc::ptr_eq(held, &table), "the same symbols, read of the header");
    assert!(back.zones(1).unwrap().unwrap().iter().all(|z| z.table.as_ref().is_some_and(|t| Arc::ptr_eq(t, held))), "one table shared");
    assert!(back.zones(0).unwrap().unwrap().iter().chain(back.zones(2).unwrap().unwrap()).all(|z| z.table.is_none()));
    assert_eq!(read_rows(&back, &pages).unwrap(), shown(&all));
    assert_eq!(addresses(&back, &pages).unwrap(), shown(&all.iter().map(|r| r[1].clone()).collect::<Vec<_>>()));
    assert_eq!(back.value(&pages, (1, &URL), 700).unwrap().to_string(), all[700][1].to_string());
    assert_eq!(back.bytes(), untabled(&back).bytes() + size_of::<Symbols>(), "counted once");
    let others = read(&pages, group.header[0], &KINDS, Some(&[0, 2])).unwrap();
    assert!(others.table(1).is_none() && others.zones(1).is_err() && others.table_bytes(1) == 0, "passed over");
    let wanted = read(&pages, group.header[0], &KINDS, Some(&[1])).unwrap();
    assert!(wanted.table(1).is_some_and(|t| **t == *table) && wanted.bytes() > size_of::<Symbols>());
}

/// Verifies: [DESIGN] RULES.md D1342, a group with no table. A group none
/// of whose chunks is coded by symbols holds no table, and its header's
/// layout says none follows, in the column layout and in the hybrid, so
/// it ends with its sketches or its lanes. A group of the hybrid layout
/// whose texts are coded by symbols holds their table as the column
/// layout does, its layout saying both, and reads back as written.
#[test]
fn a_group_with_no_coded_chunk_holds_no_table_and_the_hybrid_layout_holds_them_too() {
    let (pool, file) = file();
    for pax in [false, true] {
        let pages = pages_of(&pool, file, pax);
        let few: Vec<Row> = (0..ROWS).map(|n| vec![int(i128::from(n)), line(n)[2].clone(), line(n)[2].clone()]).collect();
        let ids: Vec<RowId> = (1..=u64::from(ROWS)).collect();
        let plain = Group::write(&pages, &KINDS, (&ids, &few), (&[], &[], &[])).unwrap();
        assert!((0..3).all(|c| plain.table(c).is_none()), "pax {pax}");
        let bytes = header::encode(&plain, &KINDS).unwrap();
        assert_eq!(bytes[LAYOUT], if pax { HYBRID } else { LANED }, "no table follows");
        assert_eq!(header::encode(&untabled(&plain), &KINDS).unwrap(), bytes, "nothing of tables in it");
        assert_eq!(read_rows(&read(&pages, plain.header[0], &KINDS, None).unwrap(), &pages).unwrap(), shown(&few));
        let (group, all) = lines(&pages);
        assert_eq!(header::encode(&group, &KINDS).unwrap()[LAYOUT], if pax { HYBRID | TABLED } else { LANED | TABLED });
        let back = read(&pages, group.header[0], &KINDS, None).unwrap();
        assert_eq!((back.pax, back.table(1).is_some()), (pax, true));
        assert_eq!(read_rows(&back, &pages).unwrap(), shown(&all), "pax {pax}");
    }
}

/// Verifies: [DESIGN] RULES.md D1342, a group whose header holds no
/// table of a column its chunks are coded by. Each chunk of the column is
/// refused with SQLCODE -916 however it is read, a chunk alone and as a
/// scan's runs, and never decoded by another table. The group's other
/// columns read as written.
#[test]
fn chunks_coded_by_a_table_their_group_does_not_hold_are_refused() {
    let (pool, file) = file();
    let pages = pages_of(&pool, file, false);
    let (group, all) = lines(&pages);
    let orphan = reread(&untabled(&group), &pages, None).unwrap();
    assert!(orphan.table(1).is_none());
    let refused = [read_rows(&orphan, &pages).err(), addresses(&orphan, &pages).err(), orphan.value(&pages, (1, &URL), 9).err()];
    assert!(refused.iter().all(|e| e.as_ref().is_some_and(|e| e.code == Code::Corrupt)), "{refused:?}");
    assert_eq!(orphan.value(&pages, (2, &TEXT), 9).unwrap().to_string(), all[9][2].to_string(), "its other columns read");
}

/// Verifies: [DESIGN] RULES.md D1342, D3857, R-ERR-2, a header's tables of
/// symbols. A header that ends with tables, cut at any byte, is refused
/// with SQLCODE -916, as is one with a byte after it. So is one whose
/// layout says tables follow where none do, whose layout holds a bit of
/// no section, whose table is of a column the group has not, of chunks
/// its column has not or of none, or whose table is not the bytes it
/// says.
#[test]
fn a_header_whose_tables_are_cut_or_damaged_is_refused() {
    let (pool, file) = memory_file(&MemoryBudget::new(MEMORY_POOL_BYTES << 7_i32), "tables").unwrap();
    let pages = pages_of(&pool, file, false);
    let (group, _) = lines(&pages);
    let bytes = header::encode(&group, &KINDS).unwrap();
    let read_back = |b: &[u8]| {
        let chain = put_chain(&pages, b, &mut Vec::new()).unwrap();
        read(&pages, chain[0], &KINDS, None).map(|g| g.table(1).is_some())
    };
    assert!(read_back(&bytes).unwrap(), "its table read");
    let section = bytes.len() - group.table_bytes(1) - 20;
    for cut in (1..bytes.len()).filter(|cut| cut % 97 == 0 || *cut >= section) {
        assert_eq!(read_back(&bytes[..cut]).unwrap_err().code, Code::Corrupt, "cut at {cut}");
    }
    assert_eq!(read_back(&[bytes.clone(), vec![0]].concat()).unwrap_err().code, Code::Corrupt, "a byte after");
    let damaged = |at: usize, byte: u8| {
        let mut bad = bytes.clone();
        bad[at] = byte;
        read_back(&bad).map_err(|e| e.code)
    };
    assert_eq!(damaged(LAYOUT, 0), Err(Code::Corrupt), "tables there, none said");
    assert_eq!(damaged(LAYOUT, bytes[LAYOUT] | 8), Err(Code::Corrupt), "a bit of no section");
    assert_eq!(damaged(LAYOUT, HYBRID | LANED | TABLED), Err(Code::Corrupt), "a hybrid said to have lanes");
    assert_eq!(damaged(section + 4, 3), Err(Code::Corrupt), "a table of a column it has not");
    assert_eq!(damaged(section + 8, 200), Err(Code::Corrupt), "a table of chunks its column has not");
    assert_eq!(damaged(section + 12, 0), Err(Code::Corrupt), "a table of no chunk");
    assert_eq!(damaged(section + 20, bytes[section + 20] - 1), Err(Code::Corrupt), "a table of fewer symbols than its bytes");
    let bare = header::encode(&untabled(&group), &KINDS).unwrap();
    let mut said = bare.clone();
    said[LAYOUT] |= TABLED;
    assert_eq!(read_back(&said).unwrap_err().code, Code::Corrupt, "tables said, none there");
    assert!(!read_back(&bare).unwrap(), "a header of no table reads, its chunks' tables then missed as they are read");
}

/// Verifies: [DESIGN] RULES.md D3857, a table of symbols for each block
/// of a column's texts. A group of texts past `BLOCK_BYTES` holds a table
/// of each block whose chunks are coded by one, each shared by the chunks
/// one after another that begin in its block, and its header holds each
/// once with the chunks it reads. Read back, each chunk shares its
/// block's table as written, the rows read as written, and the tables are
/// counted once each in what the group takes in memory.
#[test]
fn a_group_holds_a_table_for_each_block_of_its_texts() {
    let (pool, file) = memory_file(&MemoryBudget::new(MEMORY_POOL_BYTES << 7_i32), "blocks").unwrap();
    let pages = pages_of(&pool, file, false);
    let all: Vec<Row> = (0..24_000_u32).map(line).collect();
    let ids: Vec<RowId> = (1..=24_000).collect();
    let group = Group::write(&pages, &KINDS, (&ids, &all), (&[], &[], &[])).unwrap();
    let tables = group.tables(1);
    assert!(tables.len() >= 2, "a table of each block, {} of them", tables.len());
    let zones = group.zones(1).unwrap().unwrap();
    let mut seen: Vec<&Arc<Symbols>> = Vec::new();
    for zone in zones {
        let table = zone.table.as_ref().expect("each chunk coded by its block's table");
        if !seen.last().is_some_and(|last| Arc::ptr_eq(last, table)) {
            assert!(seen.iter().all(|t| !Arc::ptr_eq(t, table)), "a block's chunks one after another");
            seen.push(table);
        }
    }
    assert_eq!(seen.len(), tables.len());
    let back = read(&pages, group.header[0], &KINDS, None).unwrap();
    let read_tables = back.tables(1);
    assert_eq!(read_tables.len(), tables.len());
    assert!(read_tables.iter().zip(&tables).all(|(a, b)| ***a == ***b), "the same symbols, block by block");
    let shared = |g: &Group| {
        let held = g.tables(1);
        let chunks = g.zones(1).unwrap().unwrap();
        chunks.iter().map(|z| z.table.as_ref().and_then(|t| held.iter().position(|a| Arc::ptr_eq(a, t)))).collect::<Vec<_>>()
    };
    assert_eq!(shared(&back), shared(&group), "each chunk reads its block's table");
    assert_eq!(shown(&rows(&back, &pages, &KINDS, &[0, 1, 2], (0, 24_000)).unwrap()), shown(&all));
    assert_eq!(back.bytes(), untabled(&back).bytes() + tables.len() * size_of::<Symbols>(), "each counted once");
}
