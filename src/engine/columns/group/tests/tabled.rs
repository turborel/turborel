//! Unit tests of the tables of symbols a group holds, one a column, in
//! its header (RULES.md D1342), and of groups whose chunks hold their
//! own, as they were written before.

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
/// Where a header's layout byte lies: after its format, its first and
/// last ids, its rows and the count of the columns it is ordered by,
/// none here.
const LAYOUT: usize = 1 + 8 + 8 + 4 + 4;

/// Row `n`: its number, a web address of its number with every eleventh
/// null, and one of three colours.
fn line(n: u32) -> Row {
    let address =
        if n % 11 == 3 { Value::Null } else { Value::Char(format!("https://www.example{}.org/catalog/item-{n}.html", n % 40).into()) };
    vec![int(i128::from(n)), address, Value::Char(["red", "green", "blue"][usize::try_from(n % 3).unwrap()].into())]
}

fn pages_of(pool: &BufferPool, file: FileId, pax: bool) -> Pages<'_, Plain> {
    Pages {
        pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax,
        imprints: false,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    }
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

/// Verifies: [DESIGN] RULES.md D1342, a group's tables of symbols: a
/// group whose texts are coded by symbols holds their table once, of the
/// column, each chunk of the column coded by it and holding none of it;
/// its header's layout says tables end it, and the table ends the
/// header, written once. A column of numbers, and a column of texts
/// whose chunks all ended a dictionary though a table was chosen to size
/// them, hold none: the writer says which columns hold one after their
/// chunks are sized.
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
/// read back: the header read gives the symbols written, one table
/// shared by the column's chunks, none of the other columns, and the
/// rows as written, a chunk read alone, as a scan's runs and a value at
/// its place. The table is counted once in what the group takes in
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

/// Verifies: [DESIGN] RULES.md D1342, a group with no table: a group
/// none of whose chunks is coded by symbols holds no table, and its
/// header's layout says none follows, in the column layout and in the
/// hybrid, so it ends with its sketches as a header did before tables
/// were; a group of the hybrid layout whose texts are coded by symbols
/// holds their table as the column layout does, its layout saying both,
/// and reads back as written.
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

/// Verifies: [DESIGN] RULES.md D1342, groups written before: a group
/// that mixes chunks coded by its table with chunks that each hold a
/// table of 64 symbols at most, as they were written before, reads every
/// row as written, a chunk alone and as a scan's runs; so does a group
/// whose header names a table that none of its chunks is coded by; and
/// so does a group written before, every chunk holding its own table and
/// its header holding none, its layout byte as it was then. A chunk
/// coded by its group's table whose group holds none is refused with
/// SQLCODE -916 however it is read, never decoded by another table.
#[test]
fn chunks_written_before_read_by_their_own_tables_beside_the_groups() {
    let (pool, file) = file();
    let pages = pages_of(&pool, file, false);
    let (group, all) = lines(&pages);
    let urls: Vec<Value> = all.iter().map(|r| r[1].clone()).collect();
    let (rows_written, urls_written) = (shown(&all), shown(&urls));
    let orphan = reread(&untabled(&group), &pages, None).unwrap();
    assert!(orphan.table(1).is_none());
    let refused = [read_rows(&orphan, &pages).err(), addresses(&orphan, &pages).err(), orphan.value(&pages, (1, &URL), 9).err()];
    assert!(refused.iter().all(|e| e.as_ref().is_some_and(|e| e.code == Code::Corrupt)), "{refused:?}");
    assert_eq!(orphan.value(&pages, (2, &TEXT), 9).unwrap().to_string(), all[9][2].to_string(), "its other columns read");
    group.write_before(&pages, (1, &URL), &urls, |n| n % 2 == 1).unwrap();
    let mixed = read(&pages, group.header[0], &KINDS, None).unwrap();
    let begun = kinds(&mixed, &pages, 1);
    assert!(begun.iter().step_by(2).all(|&kind| kind == (FSST, 0)), "by the group's table");
    assert!(begun.iter().skip(1).step_by(2).all(|&(kind, own)| kind == FSST && (1..=64).contains(&own)), "by their own: {begun:?}");
    assert_eq!((read_rows(&mixed, &pages).unwrap(), addresses(&mixed, &pages).unwrap()), (rows_written.clone(), urls_written.clone()));
    assert_eq!(mixed.value(&pages, (1, &URL), ROWS - 1).unwrap().to_string(), all[all.len() - 1][1].to_string());
    group.write_before(&pages, (1, &URL), &urls, |_| true).unwrap();
    let unused = read(&pages, group.header[0], &KINDS, None).unwrap();
    assert!(unused.table(1).is_some() && kinds(&unused, &pages, 1).iter().all(|&(_, own)| own != 0), "a table no chunk is coded by");
    assert_eq!((read_rows(&unused, &pages).unwrap(), addresses(&unused, &pages).unwrap()), (rows_written.clone(), urls_written.clone()));
    let before = untabled(&group);
    assert_eq!(header::encode(&before, &KINDS).unwrap()[LAYOUT] & TABLED, 0, "the layout of a header written before");
    let old = reread(&before, &pages, None).unwrap();
    assert!(old.table(1).is_none());
    assert_eq!((read_rows(&old, &pages).unwrap(), addresses(&old, &pages).unwrap()), (rows_written, urls_written));
}

/// Verifies: [DESIGN] RULES.md D1342, R-ERR-2, a header's tables of
/// symbols: a header that ends with tables, cut at any byte, is refused
/// with SQLCODE -916, as is one with a byte after it; so is one whose
/// layout says tables follow where none do, whose layout holds a bit of
/// no section, whose table is of a column the group has not, or whose
/// table is not the bytes it says.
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
    let section = bytes.len() - group.table_bytes(1) - 12;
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
    assert_eq!(damaged(section + 12, bytes[section + 12] - 1), Err(Code::Corrupt), "a table of fewer symbols than its bytes");
    let bare = header::encode(&untabled(&group), &KINDS).unwrap();
    let mut said = bare.clone();
    said[LAYOUT] |= TABLED;
    assert_eq!(read_back(&said).unwrap_err().code, Code::Corrupt, "tables said, none there");
    assert!(!read_back(&bare).unwrap(), "a header of no table reads, its chunks' tables then missed as they are read");
}
