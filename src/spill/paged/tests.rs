//! Unit tests of the built-in spill provider and the spill byte forms
//! (RULES.md R-TEST-1).

use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::spill::{Area, DEFAULT_SPILL_BATCH, WorkAreas, bucket_key, norm_key, record_row, row_record};
use crate::value::types::TypeRegistry;
use crate::value::{Bucket, Decimal, Value};

const AREA: usize = 1 << 20;

/// An area of `AREA` bytes.
fn asked() -> Area {
    Area::new(AREA, DEFAULT_SPILL_BATCH)
}

/// Temporary files in `/tmp` of a file system in memory.
fn temp() -> (Arc<dyn FileSystem>, Arc<TempFiles>) {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    (Arc::clone(&fs), Arc::new(TempFiles::new(fs, Path::new("/tmp"))))
}

fn files(fs: &Arc<dyn FileSystem>) -> usize {
    fs.read_dir(Path::new("/tmp")).map_or(0, |found| found.len())
}

/// Verifies: [DESIGN] RULES.md D38, `SpillTable`. A key's values come back
/// in the order added. A value too long for an entry is kept in a page of
/// its own. Removing takes the first equal value, and only one that is
/// there.
#[test]
fn tables_keep_values_of_any_length_in_order() {
    let (_, temp) = temp();
    let area = PagedSpill.area(&MemoryBudget::new(AREA << 2_i32), &temp, asked()).unwrap();
    let mut table = area.table().unwrap();
    let long = vec![7_u8; 20_000];
    table.insert(b"k", b"one").unwrap();
    table.insert(b"k", &long).unwrap();
    table.insert(b"k", b"three").unwrap();
    assert_eq!(table.get(b"k").unwrap(), vec![b"one".to_vec(), long.clone(), b"three".to_vec()]);
    assert_eq!(table.get(b"other").unwrap(), Vec::<Vec<u8>>::new());
    assert!(table.remove(b"k", &long).unwrap());
    assert!(!table.remove(b"k", &long).unwrap(), "only one was there");
    assert!(!table.remove(b"other", b"one").unwrap());
    assert_eq!(table.get(b"k").unwrap(), vec![b"one".to_vec(), b"three".to_vec()]);
}

/// Verifies: [DESIGN] RULES.md D38, `SpillRun`. Records come back in the
/// order pushed, across many pages and of any length. An empty run gives
/// none. Read in batches, a page each, they come back alike, each read
/// where it lies.
#[test]
fn runs_give_their_records_in_order() {
    let (_, temp) = temp();
    let area = PagedSpill.area(&MemoryBudget::new(AREA << 2_i32), &temp, asked()).unwrap();
    let mut run = area.run().unwrap();
    let pushed: Vec<Vec<u8>> = (0_u32..5000_u32).map(|n| n.to_le_bytes().repeat(usize::try_from(n % 50).unwrap())).collect();
    for record in &pushed {
        run.push(record).unwrap();
    }
    assert_eq!(run.records().unwrap().collect::<Result<Vec<_>>>().unwrap(), pushed);
    assert_eq!(area.run().unwrap().records().unwrap().count(), 0);
    let batches = run.into_batches().unwrap().collect::<Result<Vec<Batch>>>().unwrap();
    assert!(batches.len() > 1 && batches.iter().all(|b| !b.is_empty()), "a page each");
    let read: Vec<Vec<u8>> = batches.iter().flat_map(|b| (0..b.len()).map(|at| b.get(at).unwrap().to_vec())).collect();
    assert_eq!(read, pushed);
    assert_eq!(batches[0].get(batches[0].len()), None);
    assert_eq!(area.run().unwrap().into_batches().unwrap().count(), 0);
}

/// Verifies: [DESIGN] RULES.md D38, `Spill`. An area reserves its bytes of
/// the budget while it or anything made in it lives, and its file is
/// removed after. One the budget cannot grant is refused (SQLCODE -918)
/// and leaves no file.
#[test]
fn areas_reserve_the_budget_and_remove_their_files() {
    let (fs, temp) = temp();
    let memory = MemoryBudget::new(AREA + (AREA >> 1_i32));
    let area = PagedSpill.area(&memory, &temp, asked()).unwrap();
    let table = area.table().unwrap();
    assert_eq!((memory.reserved(), files(&fs)), (AREA, 1));
    let refused = PagedSpill.area(&memory, &temp, asked()).err().map(|e| e.code);
    assert_eq!((refused, files(&fs)), (Some(Code::Resources), 1));
    drop(area);
    assert_eq!(memory.reserved(), AREA, "its table holds it");
    drop(table);
    assert_eq!((memory.reserved(), files(&fs)), (0, 0));
}

/// Verifies: [DESIGN] RULES.md D38, `TempFiles::clear`. The files of spill
/// areas left in a directory are removed, and others kept. A directory not
/// made is nothing to clear. `WorkAreas` makes its areas there once told.
#[test]
fn files_left_are_cleared() {
    let (fs, temp) = temp();
    temp.clear().unwrap();
    for name in ["/tmp/a.spill", "/tmp/b.spill", "/tmp/keep"] {
        fs.create_dir_all(Path::new("/tmp")).unwrap();
        fs.open(Path::new(name), crate::disk::io::OpenMode::CreateNew).unwrap();
    }
    let work = WorkAreas::new(MemoryBudget::new(AREA << 1_i32));
    work.set_temp(TempFiles::new(Arc::clone(&fs), Path::new("/tmp"))).unwrap();
    assert_eq!(fs.read_dir(Path::new("/tmp")).unwrap(), vec![Path::new("/tmp/keep").to_path_buf()]);
    let area = work.area(asked()).unwrap();
    assert_eq!(files(&fs), 2);
    drop(area);
    assert!(format!("{work:?}").contains("/tmp"));
}

/// Verifies: [DESIGN] RULES.md D38. A row's record gives the row back. Keys
/// are the same bytes exactly when their buckets or values are identical.
/// A malformed record or page is SQLCODE -916.
#[test]
fn byte_forms_round_trip_and_tell_keys_apart() {
    let row = vec![Value::Null, Value::Char("AB".into()), Value::Exact(Decimal::new(15, 1)), Value::Approx(2.5_f64)];
    let literals = |r: &[Value]| r.iter().map(Value::to_literal).collect::<Vec<_>>();
    let types = TypeRegistry::default();
    assert_eq!(literals(&record_row(&row_record(&row), &types).unwrap()), literals(&row));
    assert_eq!(record_row(b"\xff", &types).err().map(|e| e.code), Some(Code::Corrupt));
    let norms = |r: &[Value]| norm_key(&r.iter().map(Value::norm).collect::<Vec<_>>());
    assert_eq!(norms(&row), norms(&row));
    assert_ne!(norms(&[Value::Char("A".into()), Value::Char("B".into())]), norms(&[Value::Char("AB".into())]));
    assert_ne!(norms(&[Value::Exact(Decimal::new(1, 0))]), norms(&[Value::Approx(1.0_f64)]));
    assert_ne!(bucket_key(&[Bucket::Char("A".into())]), bucket_key(&[Bucket::Number(0)]));
    assert_eq!(split(&[1, 0, 0, 0, 0, 0, 0, 0, 9]).unwrap(), vec![vec![9_u8]]);
    assert_eq!(split(&[2, 0, 0, 0, 0, 0, 0, 0, 9]).err().map(|e| e.code), Some(Code::Corrupt));
    assert_eq!(split(&[1, 0]).err().map(|e| e.code), Some(Code::Corrupt));
    assert_eq!(bounds(&[1, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap(), vec![(8_usize, 9_usize), (17_usize, 17_usize)]);
    assert_eq!(bounds(&[2, 0, 0, 0, 0, 0, 0, 0, 9]).err().map(|e| e.code), Some(Code::Corrupt));
    assert_eq!(bounds(&[u8::MAX; 8]).err().map(|e| e.code), Some(Code::Corrupt), "past any length");
}

/// The bytes of the one spill file in `/tmp` of `fs`.
fn file_bytes(fs: &Arc<dyn FileSystem>) -> u64 {
    let files = fs.read_dir(Path::new("/tmp")).unwrap();
    let [only] = files.as_slice() else { panic!("{files:?}") };
    fs.open(only, crate::disk::io::OpenMode::ReadOnly).unwrap().size().unwrap()
}

/// Verifies: [DESIGN] RULES.md D38, `SpillRun::into_records`. A run read
/// once gives its pages back as they are read. So the next run of as many
/// records is written in them, and the area's file grows no more. A run
/// read so that it may be read again keeps its pages, and the next grows
/// the file. Read in batches, a run gives them back alike.
#[test]
fn a_run_read_once_gives_its_pages_back() {
    let (fs, temp) = temp();
    let area = PagedSpill.area(&MemoryBudget::new(AREA << 2_i32), &temp, Area::new(64 << 10, 4 << 10)).unwrap();
    let record = vec![7_u8; 1000];
    let written = || {
        let mut run = area.run().unwrap();
        for _ in 0_u32..500_u32 {
            run.push(&record).unwrap();
        }
        run
    };
    assert_eq!(written().into_records().unwrap().count(), 500);
    let once = file_bytes(&fs);
    assert_eq!(written().into_records().unwrap().count(), 500);
    assert_eq!(file_bytes(&fs), once, "written in the pages given back");
    let mut kept = written();
    assert_eq!(kept.records().unwrap().count(), 500);
    assert_eq!(kept.records().unwrap().count(), 500, "read again");
    assert_eq!(written().into_records().unwrap().count(), 500);
    let grown = file_bytes(&fs);
    assert!(grown > once, "the kept run's pages are its own");
    assert_eq!(written().into_batches().unwrap().map(|b| b.unwrap().len()).sum::<usize>(), 500);
    assert_eq!(written().into_batches().unwrap().count(), 100, "five records to a page, a batch filled past 4 KiB");
    assert_eq!(file_bytes(&fs), grown, "read in batches, given back too");
}
