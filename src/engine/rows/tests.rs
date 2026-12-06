//! Unit tests of the row store (RULES.md R-TEST-1, R-TEST-2, R-TEST-7).
//! They cover the checks of pages read, the versions kept and read, the
//! pages a dropped table frees, the costs a plan is given, the pages read
//! ahead, and the validation of writes.

use turborel_test_support::Scratch;

use super::meta::{Meta, parse_meta};
use super::mvcc::Reader;
use super::*;
use crate::disk::buffer::Clock;
use crate::disk::encoding::Pipeline;
use crate::disk::io::OsFileSystem;
use crate::disk::pager::Pager;
use crate::engine::record::Reference;
use crate::error::Code;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::log::MemoryLog;
use crate::settings::Configurable;
use crate::value::DataType;

mod fill;
mod long_vectors;
mod read;

/// Verifies: [DESIGN] RULES.md D31, values out of line. A reference
/// read for another row or another column than its page holds is
/// refused with SQLCODE -916, never answered with another row's value.
/// A meta page of another length or format is not one.
#[test]
fn stale_references_are_refused() {
    let scratch = Scratch::new("unit-rows");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table =
        RowTable::create(&files, &[DataType::character(9)], TableOptions { out_of_line: Some(2), ..TableOptions::default() }).unwrap();
    let page = table.put_value(7, 0, b"long").unwrap();
    let reference = Reference { column: 0, at: page.0, length: 4 };
    assert_eq!(table.get_value(7, reference).unwrap(), b"long");
    assert_eq!(table.get_value(8, reference).err().map(|e| e.code), Some(Code::Corrupt), "another row");
    let other_column = Reference { column: 1, ..reference };
    assert_eq!(table.get_value(7, other_column).err().map(|e| e.code), Some(Code::Corrupt), "another column");
    let meta = Meta { tree: PageId(3), reserved: 9, directory: 11, zones: 13, rows: 17, lobs: 19, statistics: 23 };
    assert_eq!(parse_meta(&meta_content(meta)), Some(meta));
    assert_eq!(parse_meta(&[TABLE_FORMAT; 3]), None);
    let content = meta_content(meta);
    assert_eq!(parse_meta(&content[..content.len() - 8]), None, "a meta page cut short");
    let mut other_format = meta_content(meta);
    other_format[0] = 3;
    assert_eq!(parse_meta(&other_format), None);
}

/// Verifies: [DESIGN] RULES.md D29, D31, garbage collection. What an
/// undone change appended to the undo store stays readable by a
/// transaction open when it was undone, and is released once that
/// transaction has ended.
///
/// Regression (RULES.md R-TEST-7). A transaction's change, undone, put
/// the old entry back in the tree and released at once the committed
/// version it had appended to the undo store. A reader that had read the
/// undone version, and was going back from it, found it gone with SQLCODE
/// -916. It was seen as a rare failure of
/// `mvcc::transfers_on_threads_keep_the_total`. The version is kept until
/// every transaction open then has ended.
#[test]
fn an_undone_change_keeps_its_older_version_for_open_readers() {
    let scratch = Scratch::new("unit-undone");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = RowTable::create(&files, &[DataType::character(5)], TableOptions::default()).unwrap();
    let id = table.insert(NO_TRANSACTION, vec![crate::value::Value::Char("old  ".into())]).unwrap();
    let (writer, reader) = (10, 11);
    table.begin(writer, 9).unwrap();
    table.begin(reader, 9).unwrap();
    table.update(writer, id, vec![crate::value::Value::Char("new  ".into())]).unwrap();
    let seen = table.tree.get(&key(id)).unwrap().unwrap();
    table.rollback(writer).unwrap();
    table.gc(9, &mut |_, _, _| true).unwrap();
    let found = table.visible_from(seen, Reader::At { tx: reader, snapshot: 9 }).unwrap().unwrap();
    assert_eq!(table.decode(id, &found, None).unwrap()[0].to_string(), "old  ");
    table.commit(reader, 9);
    table.gc(12, &mut |_, _, _| true).unwrap();
    assert_eq!(files.undo().pinned(), 0, "released once the reader ended");
}

/// Verifies: [DESIGN] RULES.md D1321, an older version lost. A reader
/// going back to a version the undo store no longer holds is refused with
/// SQLCODE -916. The message tells who read, each version walked with its
/// maker as written and as read, the position not found, the oldest
/// position pinned, the position the log is kept from, and the store's
/// latest snapshot and horizon, in under 512 bytes and with no value of
/// the row.
#[test]
fn an_older_version_lost_tells_what_the_store_knew() {
    let scratch = Scratch::new("unit-lost");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = RowTable::create(&files, &[DataType::character(5)], TableOptions::default()).unwrap();
    let id = table.insert(NO_TRANSACTION, vec![crate::value::Value::Char("abcde".into())]).unwrap();
    let (writer, reader) = (10, 11);
    table.begin(reader, 9).unwrap();
    table.begin(writer, 9).unwrap();
    table.update(writer, id, vec![crate::value::Value::Char("vwxyz".into())]).unwrap();
    table.commit(writer, 12);
    let newest = table.tree.get(&key(id)).unwrap().unwrap();
    let at = version::Version::parse(&newest).unwrap().older.unwrap();
    files.undo().release(at);
    files.undo().truncate().unwrap();
    let lost = table.visible_in(&newest, Reader::At { tx: reader, snapshot: 9 }).err().unwrap();
    assert_eq!(lost.code, Code::Corrupt);
    let at = at.0;
    let told = [
        format!("at {at}, is not in the undo store"),
        "; read by transaction 11 at 9; walked from ".to_owned(),
        format!(" read committed 12, {at} not found; "),
        format!("oldest pinned none, log kept from {}; ", at + 1),
        "latest snapshot 9, horizon 0".to_owned(),
    ];
    for part in told {
        assert!(lost.msg.contains(&part), "{part:?} in {:?}", lost.msg);
    }
    assert!(!lost.msg.contains("abcde") && !lost.msg.contains("vwxyz") && lost.msg.len() < 512, "{}", lost.msg);
}

/// Verifies: [DESIGN] RULES.md D29, D31, writes to deleted rows. A
/// transaction cannot update or delete a row it deleted itself, nor one a
/// committed transaction it sees deleted (SQLCODE -910, no such row). One
/// whose snapshot is before that deletion is refused as a conflict
/// (SQLCODE -911), as the row changed after it began.
#[test]
fn deleted_rows_cannot_be_written() {
    let scratch = Scratch::new("unit-deleted");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = RowTable::create(&files, &[DataType::character(5)], TableOptions::default()).unwrap();
    let row = || vec![crate::value::Value::Char("x    ".into())];
    let (a, b) = (table.insert(NO_TRANSACTION, row()).unwrap(), table.insert(NO_TRANSACTION, row()).unwrap());
    let code = |r: Result<()>| r.err().map(|e| e.code);
    table.begin(10, 1).unwrap();
    table.delete(10, a).unwrap();
    assert_eq!(code(table.update(10, a, row())), Some(Code::Api), "its own deletion");
    assert_eq!(code(table.delete(10, a)), Some(Code::Api));
    table.begin(11, 1).unwrap();
    table.delete(11, b).unwrap();
    table.validate(11, 2).unwrap();
    table.commit(11, 2);
    table.begin(12, 2).unwrap();
    assert_eq!(code(table.update(12, b, row())), Some(Code::Api), "a deletion it sees");
    assert_eq!(code(table.update(10, b, row())), Some(Code::Conflict), "a deletion after its snapshot");
}

/// Verifies: [DESIGN] RULES.md D29, `TableStorage::newest` and
/// `write_newest`. The newest state of a row names the open transaction
/// changing it, and, once it commits, stamps its version with its commit.
/// A transaction whose snapshot is older writes over that version given
/// its stamp. It is refused (SQLCODE -911) given another, or while
/// another transaction's change is open.
#[test]
fn the_newest_version_is_written_over_by_its_stamp() {
    let scratch = Scratch::new("unit-newest");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = RowTable::create(&files, &[DataType::character(5)], TableOptions::default()).unwrap();
    let row = |s: &str| vec![crate::value::Value::Char(format!("{s:<5}").into())];
    let a = table.insert(NO_TRANSACTION, row("x")).unwrap();
    let code = |r: Result<()>| r.err().map(|e| e.code);
    let shown = |r: Option<Row>| r.map(|r| r.iter().map(ToString::to_string).collect::<String>());
    table.begin(10, 1).unwrap();
    table.begin(11, 1).unwrap();
    table.update(11, a, row("y")).unwrap();
    let open = table.newest(10, a).unwrap();
    assert_eq!((open.writer, open.stamp, shown(open.row)), (Some(11), 0, shown(Some(row("x")))));
    assert_eq!(code(table.write_newest(10, a, Some(&row("z")), 0)), Some(Code::Conflict), "a change open");
    table.validate(11, 2).unwrap();
    table.commit(11, 2);
    let committed = table.newest(10, a).unwrap();
    assert_eq!((committed.writer, committed.stamp, shown(committed.row)), (None, 2, shown(Some(row("y")))));
    assert_eq!(code(table.update(10, a, row("z"))), Some(Code::Conflict), "after its snapshot");
    assert_eq!(code(table.write_newest(10, a, Some(&row("z")), 1)), Some(Code::Conflict), "another stamp");
    table.write_newest(10, a, Some(&row("z")), 2).unwrap();
    assert_eq!(shown(table.newest(10, a).unwrap().row), shown(Some(row("z"))), "its own change");
}

/// Verifies: [DESIGN] RULES.md D29, `TableStorage::preserving`. A
/// transaction whose writes keep what every snapshot reads fails no reader
/// of the rows it rewrites, and none fails it. The same writes of another
/// transaction fail the reader at its commit.
#[test]
fn preserving_writes_fail_no_reader() {
    let scratch = Scratch::new("unit-preserving");
    for preserving in [true, false] {
        let pager = Pager::create(
            &OsFileSystem,
            &scratch.path(&format!("rows-{preserving}")),
            Arc::new(Crc::new(CRC32_ISCSI).unwrap()),
            Pipeline::none(),
            4096,
        )
        .unwrap();
        let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
        let file = pool.add_pager(Arc::new(pager));
        let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
        let table = RowTable::create(&files, &[DataType::character(5)], TableOptions::default()).unwrap();
        let row = |s: &str| vec![crate::value::Value::Char(format!("{s:<5}").into())];
        let a = table.insert(NO_TRANSACTION, row("a")).unwrap();
        table.begin(20, 1).unwrap();
        assert!(table.get(20, a).unwrap().is_some(), "read by the reader");
        table.insert(20, row("r")).unwrap();
        table.begin(21, 1).unwrap();
        if preserving {
            table.preserving(21).unwrap();
        }
        assert!(table.get(21, a).unwrap().is_some());
        table.delete(21, a).unwrap();
        table.insert(21, row("a")).unwrap();
        table.validate(21, 2).unwrap();
        table.commit(21, 2);
        let reader = table.validate(20, 3).err().map(|e| e.code);
        assert_eq!(reader, if preserving { None } else { Some(Code::Conflict) }, "preserving {preserving}");
    }
}

/// Verifies: [DESIGN] RULES.md D29, D448, the validated kept in the order
/// of their commits. A transaction validated after another that commits
/// later, as two commits at once may be, is still found by a reader whose
/// snapshot is before its commit, which a reader walking only those
/// committed after its snapshot must not pass over. The writer of row `a`
/// commits at 11 and validates first. One of row `b` commits at 5 and
/// validates next. A reader of `a` at snapshot 8, committing at 13, missed
/// the change of `a` and is refused, and one at snapshot 11 is not.
#[test]
fn a_validation_out_of_commit_order_is_still_checked() {
    for (snapshot, refused) in [(8, true), (11, false)] {
        let table = RowTable::create(&small_pool(), &[DataType::character(5)], TableOptions::default()).unwrap();
        let row = |s: &str| vec![crate::value::Value::Char(format!("{s:<5}").into())];
        let (a, b) = (table.insert(NO_TRANSACTION, row("a")).unwrap(), table.insert(NO_TRANSACTION, row("b")).unwrap());
        for (tx, id) in [(30, a), (31, b)] {
            table.begin(tx, 1).unwrap();
            table.update(tx, id, row("new")).unwrap();
        }
        table.validate(30, 11).unwrap();
        table.validate(31, 5).unwrap();
        table.commit(30, 11);
        table.commit(31, 5);
        table.begin(40, snapshot).unwrap();
        assert!(table.get(40, a).unwrap().is_some());
        table.insert(40, row("r")).unwrap();
        let reader = table.validate(40, 13).err().map(|e| e.code);
        assert_eq!(reader, refused.then_some(Code::Conflict), "snapshot {snapshot}");
    }
}

/// Verifies: [DESIGN] `TableStorage::versions`, what an index build counts.
/// Of the versions committed by `as_of`, it counts each one a reader at or
/// after `horizon` may read, and each one collection will take back that
/// none can read. It counts no version committed after `as_of`, nor one
/// not yet committed, whose writers count them (`Database::create_index`).
#[test]
fn versions_are_those_committed_by_a_time() {
    let scratch = Scratch::new("unit-versions");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = Arc::new(RowTable::create(&files, &[DataType::character(1)], TableOptions::default()).unwrap());
    let value = |v: &str| vec![crate::value::Value::Char(v.into())];
    let id = table.insert(NO_TRANSACTION, value("a")).unwrap();
    table.begin(10, 9).unwrap();
    table.update(10, id, value("b")).unwrap();
    table.commit(10, 12);
    table.begin(20, 12).unwrap();
    table.update(20, id, value("c")).unwrap();
    let versions = |horizon, as_of| {
        let mut found: Vec<String> = Arc::clone(&table).versions(horizon, as_of, &[0]).map(|r| r.unwrap().1[0].to_string()).collect();
        found.sort();
        found
    };
    assert_eq!(versions(9, 11), ["a"], "b is committed after 11, c not at all");
    assert_eq!(versions(9, 12), ["a", "b"]);
    assert_eq!(versions(13, 12), ["a", "b"], "a, no longer read, is collection's to take back");
    table.gc(13, &mut |_, _, _| true).unwrap();
    assert_eq!(versions(13, 12), ["b"], "taken back");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.18 GR2], RULES.md D33. A
/// dropped table frees every page it took, its rows', the values they keep
/// out of line, its older versions' and its tree's. It frees them when the
/// last reference to it goes, not when it is discarded. A table not
/// discarded keeps them, and a new table reuses them.
#[test]
fn a_discarded_table_frees_its_pages_when_it_goes() {
    let fs = crate::disk::memory::MemoryFileSystem::new();
    let pager = Arc::new(
        Pager::create(&fs, std::path::Path::new("/rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap(),
    );
    let pool = Arc::new(BufferPool::new(64, Box::new(Clock::new(64))).unwrap());
    let file = pool.add_pager(Arc::clone(&pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let types = [DataType::character(900)];
    let long = |n: u64| vec![crate::value::Value::Char(format!("{n:>900}").into())];
    let written = |table: &RowTable| {
        let ids: Vec<RowId> = (0..300).map(|n| table.insert(NO_TRANSACTION, long(n)).unwrap()).collect();
        table.begin(10, 1).unwrap();
        for &id in ids.iter().take(50) {
            table.update(10, id, long(id + 1000)).unwrap();
        }
        table.validate(10, 2).unwrap();
        table.commit(10, 2);
    };
    let in_use = || pager.page_count() - pager.free_pages();
    let before = in_use();
    let kept = RowTable::create(&files, &types, TableOptions::default()).unwrap();
    written(&kept);
    let with_kept = in_use();
    drop(kept);
    assert_eq!(in_use(), with_kept, "not discarded: kept");
    let dropped = Arc::new(RowTable::create(&files, &types, TableOptions::default()).unwrap());
    written(&dropped);
    let (size, with_both) = (pager.page_count(), in_use());
    assert!(with_both > with_kept, "it took pages");
    let reader = Arc::clone(&dropped);
    dropped.discard();
    drop(dropped);
    assert_eq!(in_use(), with_both, "a reader still holds it");
    drop(reader);
    assert_eq!(in_use(), with_kept, "every page it took freed");
    let again = RowTable::create(&files, &types, TableOptions::default()).unwrap();
    written(&again);
    assert_eq!(pager.page_count(), size, "its pages reused, the file not grown");
    assert!(with_kept > before);
}

/// Verifies: [DESIGN] RULES.md D25, D29, `TableStorage::garbage`. The
/// versions awaiting collection are read as they are pulled, only those
/// superseded by commits at or before the timestamp asked for, and the
/// superseded rows as they were.
#[test]
fn garbage_is_read_as_of_a_commit() {
    let scratch = Scratch::new("unit-garbage");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = Arc::new(RowTable::create(&files, &[DataType::character(5)], TableOptions::default()).unwrap());
    let char = |s: &str| vec![crate::value::Value::Char(s.into())];
    let id = table.insert(NO_TRANSACTION, char("first")).unwrap();
    for (tx, at, value) in [(10, 20, "secnd"), (11, 30, "third")] {
        table.begin(tx, at - 5).unwrap();
        table.update(tx, id, char(value)).unwrap();
        table.validate(tx, at).unwrap();
        table.commit(tx, at);
    }
    let read = |as_of| Arc::clone(&table).garbage(as_of).map(|r| r.unwrap().1[0].to_string()).collect::<Vec<_>>();
    assert_eq!(read(10), Vec::<String>::new());
    assert_eq!(read(25), ["first"]);
    assert_eq!(read(30), ["first", "secnd"]);
}

/// Files of a pool of 16 frames of 4 KiB pages, in memory, for the tests
/// of a fetch's cost.
fn small_pool() -> TableFiles {
    let fs = crate::disk::memory::MemoryFileSystem::new();
    let pager =
        Pager::create(&fs, std::path::Path::new("/rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    TableFiles::new(pool, file, Arc::new(MemoryLog::new()))
}

/// A row of 200 characters, `n` the last.
fn wide(n: u32) -> Row {
    vec![crate::value::Value::Char(format!("{n:>200}").into())]
}

/// Verifies: [DESIGN] RULES.md D35, a fetch's cost (`TableStorage::fetch_cost`).
/// A small table the buffer pool holds costs `ROW_FETCH_HELD` a fetch,
/// however large another table of its file grows. Regression test
/// (R-TEST-7). Its share of the pool was the pool over its file's pages in
/// use, the same for each of the file's tables, so it was priced near a
/// table the pool holds little of. Once a table has counted
/// `LEAST_LOOKUPS` lookups, the pages they missed price it. The small
/// table missed none. The large one, read scattered through a pool of 16
/// frames, missed most.
#[test]
fn a_fetch_is_priced_by_what_its_table_reads() {
    let files = small_pool();
    let types = [DataType::character(200)];
    let small = RowTable::create(&files, &types, TableOptions::default()).unwrap();
    let ids: Vec<RowId> = (0..10_u32).map(|n| small.insert(NO_TRANSACTION, wide(n)).unwrap()).collect();
    let held = |cost: f64| (cost - frozen::ROW_FETCH_HELD).abs() < 1e-9_f64;
    assert!(held(small.fetch_cost(1)), "{}", small.fetch_cost(1));
    let large = RowTable::create(&files, &types, TableOptions::default()).unwrap();
    let many: Vec<RowId> = (0..2000_u32).map(|n| large.insert(NO_TRANSACTION, wide(n)).unwrap()).collect();
    assert!(held(small.fetch_cost(1)), "its own share, not its file's: {}", small.fetch_cost(1));
    for _ in 0..frozen::LEAST_LOOKUPS {
        for &id in &ids {
            small.tree.get(&key(id)).unwrap();
        }
    }
    // Its pages read again once, after the large table's took the pool.
    assert!(small.fetch_cost(1) < frozen::ROW_FETCH_HELD + 0.1_f64, "its lookups found its pages: {}", small.fetch_cost(1));
    for n in 0..frozen::LEAST_LOOKUPS {
        let at = usize::try_from(n.wrapping_mul(7919_u64) % 2000_u64).unwrap();
        large.tree.get(&key(many[at])).unwrap();
    }
    let missed = large.fetch_cost(1);
    assert!(missed > 10.0_f64 && missed <= frozen::ROW_FETCH_CACHED, "{missed}");
}

/// Verifies: [DESIGN] RULES.md D35, D3894. Before its lookups or its
/// statistics price it, a table's share the pool holds is the pool's bytes
/// over its rows' at the fewest bytes its column types give a record, which
/// of a column of 200 characters are the record's bytes, and its entries'.
#[test]
fn a_table_unread_is_priced_by_the_bytes_its_types_give() {
    let files = small_pool();
    let table = RowTable::create(&files, &[DataType::character(200)], TableOptions::default()).unwrap();
    for n in 0..1000_u32 {
        table.insert(NO_TRANSACTION, wide(n)).unwrap();
    }
    let least = table.format.least_bytes();
    assert!(least > 200, "the characters and the header: {least}");
    let page = f64::from(u32::try_from(table.pool.capacity(table.file).unwrap()).unwrap());
    let pool = f64::from(u32::try_from(table.pool.frames()).unwrap()) * page;
    let rows = 1000.0_f64 * (f64::from(u32::try_from(least).unwrap()) + frozen::ENTRY_BYTES);
    assert!((table.held_share() - pool / rows).abs() < 1e-9_f64, "{} {}", table.held_share(), pool / rows);
}

/// Verifies: [DESIGN] RULES.md D31, D35. A scan of the tree's rows costs
/// `ROW_SCAN_MISSED` more of the share of its pages the pool does not
/// hold. It costs none more of a table the pool holds, and more of one of
/// 2,000 wide rows in 16 frames. A page missed costs more than one held as
/// a fetch's does, from the system's cache (`TableStorage::miss_cost`).
#[test]
fn a_scan_is_priced_by_what_its_pool_holds() {
    let files = small_pool();
    let table = RowTable::create(&files, &[DataType::character(200)], TableOptions::default()).unwrap();
    table.insert(NO_TRANSACTION, wide(0_u32)).unwrap();
    assert!((table.scan_cost(&[0]) - 1.0_f64).abs() < 1e-9_f64, "held: a row, all its columns read");
    for n in 1..2000_u32 {
        table.insert(NO_TRANSACTION, wide(n)).unwrap();
    }
    let missed = 1.0_f64 - table.held_share();
    assert!(missed > 0.5_f64, "{missed}");
    let scanned = 2000.0_f64 * (1.0_f64 + frozen::ROW_SCAN_MISSED * missed);
    assert!((table.scan_cost(&[0]) - scanned).abs() < 1e-6_f64, "{} {scanned}", table.scan_cost(&[0]));
    files.system_cache.store(u64::MAX, Ordering::Release);
    assert!((table.miss_cost() - (frozen::ROW_FETCH_CACHED - frozen::ROW_FETCH_HELD)).abs() < 1e-9_f64, "{}", table.miss_cost());
}

/// Verifies: [DESIGN] RULES.md D35, D36. A fetch the pool misses is
/// priced as read from the system's cache by the share of the file past
/// the pool STORAGE.SYSTEM_CACHE_BYTES holds, and the rest as from the
/// disk. It costs `ROW_FETCH_CACHED` while the cache holds all,
/// `ROW_FETCH_DISK` at 0, and more as it holds less. It is priced as held
/// while the file fits the pool.
#[test]
fn a_fetch_is_priced_by_the_system_cache() {
    let files = small_pool();
    let table = RowTable::create(&files, &[DataType::character(200)], TableOptions::default()).unwrap();
    table.insert(NO_TRANSACTION, wide(0_u32)).unwrap();
    files.system_cache.store(0_u64, Ordering::Release);
    assert!((table.fetch_cost(1) - frozen::ROW_FETCH_HELD).abs() < 1e-9_f64, "the file fits the pool");
    for n in 1..2000_u32 {
        table.insert(NO_TRANSACTION, wide(n)).unwrap();
    }
    let mut costs = Vec::new();
    for cache in [u64::MAX, 1_u64 << 18_u32, 1_u64 << 17_u32, 1_u64 << 16_u32, 0_u64] {
        files.system_cache.store(cache, Ordering::Release);
        costs.push(table.fetch_cost(1));
    }
    assert!(costs.windows(2).all(|w| w[0] < w[1]), "{costs:?}");
    let missed = 1.0_f64 - table.held_share();
    let from = |each: f64| frozen::ROW_FETCH_HELD + (each - frozen::ROW_FETCH_HELD) * missed;
    assert!((costs[0] - from(frozen::ROW_FETCH_CACHED)).abs() < 1e-9_f64, "{costs:?}");
    assert!((costs[4] - from(frozen::ROW_FETCH_DISK)).abs() < 1e-9_f64, "{costs:?}");
}

/// Verifies: [DESIGN] RULES.md D30, D36. The row store gives the pages read
/// ahead, STORAGE.READ_AHEAD_PAGES, to its pool as it is told the
/// settings. It gives them to its data file's, and to its pages' in memory
/// before they are made, as they are made, and after.
#[test]
fn its_pool_reads_ahead_the_pages_set() {
    use crate::disk::buffer::READ_AHEAD_PAGES;
    use crate::settings::Settings;
    let told = |pages: i128| {
        let mut settings = Settings::default();
        settings.set("STORAGE.READ_AHEAD_PAGES", Some(&crate::value::Value::Exact(crate::value::Decimal::new(pages, 0)))).unwrap();
        settings
    };
    let fs = crate::disk::memory::MemoryFileSystem::new();
    let pager =
        Pager::create(&fs, std::path::Path::new("/rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let store = RowStore::new(files.clone(), TableOptions::default());
    assert_eq!(files.pool.read_ahead_pages(), READ_AHEAD_PAGES);
    Configurable::configure(&store, &told(5));
    assert_eq!(files.pool.read_ahead_pages(), 5_usize, "the data file's");
    let in_memory = RowStore::sharing(TableOptions::default(), crate::engine::MemoryPages::new(1 << 20_u32));
    Configurable::configure(&in_memory, &told(3));
    let made = in_memory.files().unwrap();
    assert_eq!(made.pool.read_ahead_pages(), 3_usize, "as its pages are made");
    Configurable::configure(&in_memory, &Settings::default());
    assert_eq!(made.pool.read_ahead_pages(), READ_AHEAD_PAGES, "after");
}

/// Verifies: [DESIGN] RULES.md D30, D55. Pages in memory have their pool
/// served by the reader they are given, made before it is given or after.
/// Pages asked for are queued for it, a window of them at most, not read
/// at once.
#[test]
fn pages_in_memory_are_read_ahead_by_their_reader() {
    use crate::disk::buffer::{Ahead, AheadReader};
    for made_first in [false, true] {
        let pages = crate::engine::MemoryPages::new(1 << 20_u32);
        let reader = AheadReader::new();
        if !made_first {
            pages.use_reader(Arc::clone(&reader));
        }
        let (pool, file) = pages.file("pages").unwrap();
        if made_first {
            pages.use_reader(Arc::clone(&reader));
        }
        let mut ahead = Ahead::default();
        let past: Vec<u64> = (100..164).collect();
        assert_eq!(pool.ahead_pages(&mut ahead, file, &past), 16_usize, "a window, of 128 frames");
        assert_eq!(pool.ahead_pages(&mut ahead, file, &past[16..]), 0_usize, "queued, so no room: {made_first}");
    }
}

/// Verifies: [DESIGN] RULES.md D29, a scan's reads by row id. What a scan
/// keeps of a transaction's bookkeeping serves that transaction's reads of
/// that table only while it is open there. Ended by commit or by rollback,
/// or read through another table, the read is refused as one by a
/// transaction that has not begun (SQLCODE -900).
#[test]
fn a_scan_keeps_a_transactions_bookkeeping_only_while_it_is_open() {
    let pages = crate::engine::MemoryPages::new(1 << 20_u32);
    let (pool, file) = pages.file("kept").unwrap();
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let table = RowTable::create(&files, &[DataType::character(1)], TableOptions::default()).unwrap();
    let other = RowTable::create(&files, &[DataType::character(1)], TableOptions::default()).unwrap();
    let id = table.insert(NO_TRANSACTION, vec![crate::value::Value::Char("7".into())]).unwrap();
    let api = Some(Code::Api);
    for committed in [true, false] {
        let mut near = Near::default();
        table.begin(10, 9).unwrap();
        assert!(table.get_near(10, id, None, &mut near).unwrap().is_some(), "first read, found in the map");
        assert!(table.get_near(10, id, None, &mut near).unwrap().is_some(), "second read, kept");
        assert_eq!(other.get_near(10, id, None, &mut near).err().map(|e| e.code), api, "another table's read");
        if committed {
            table.commit(10, 9);
        } else {
            table.rollback(10).unwrap();
        }
        assert_eq!(table.get_near(10, id, None, &mut near).err().map(|e| e.code), api, "ended, committed {committed}");
    }
}

/// Verifies: [DESIGN] RULES.md D443, D750, D751. Collection reads the row
/// of a version only when the removal needs it. One whose successor kept
/// the columns asked about is removed unread. One whose successor changed
/// them is read, of its columns only those the removal asks for, and
/// given back.
#[test]
fn collection_reads_only_the_versions_it_needs() {
    use crate::storage::{Kept, Needed};
    use crate::value::Value;
    let scratch = Scratch::new("unit-needed");
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let files = TableFiles::new(Arc::clone(&pool), pool.add_pager(Arc::new(pager)), Arc::new(MemoryLog::new()));
    let table = RowTable::create(&files, &[DataType::character(5), DataType::character(5)], TableOptions::default()).unwrap();
    let id = table.insert(NO_TRANSACTION, vec![Value::Char("key  ".into()), Value::Char("v0   ".into())]).unwrap();
    let mut read = Vec::new();
    for (tx, (key, kept)) in [(10, ("key  ", 0b01)), (12, ("other", 0))] {
        table.begin(tx, tx - 1).unwrap();
        table.update(tx, id, vec![Value::Char(key.into()), Value::Char(format!("v{tx}  ").into())]).unwrap();
        assert_eq!(table.keep_entries(tx, id, kept), kept);
        table.commit(tx, tx + 1);
        let needs = |of: Kept| of.unchanged & 0b01 == 0;
        let removed = |_, row: Row, _| {
            read.push(row.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
            true
        };
        table.gc(tx + 2, &mut Needed { needs, columns: &|| Some(&[1][..]), removed }).unwrap();
    }
    assert_eq!(read, ["NULL,v10  "], "only the version whose key changed after it is read, of the column asked for");
    assert_eq!(files.undo().pinned(), 0, "every version superseded removed");
}
