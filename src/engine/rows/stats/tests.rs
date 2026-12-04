//! Unit tests of the row store's statistics (`stats.rs`, RULES.md
//! R-TEST-1). A large table is sampled, a small one read whole, and the
//! runs are chosen with the chance they should be.

use std::sync::Arc;

use super::{CHUNK_IDS, SAMPLED_ROWS, sampled};
use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::engine::rows::{RowTable, TableFiles, TableOptions};
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::log::MemoryLog;
use crate::storage::TableStorage;
use crate::txn::NO_TRANSACTION;
use crate::value::{DataType, Decimal, Spelled, Value};

/// A table of `rows` rows, its first column 0 to `rows - 1`, its
/// second that modulo 10, its third that divided by 64, each value of
/// the third held by rows next to each other.
fn table_of(rows: u64) -> RowTable {
    let fs = MemoryFileSystem::new();
    let crc = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Arc::new(Pager::create(&fs, std::path::Path::new("/rows"), crc, Pipeline::none(), 4096).unwrap());
    let pool = Arc::new(BufferPool::new(1024, Box::new(Clock::new(1024))).unwrap());
    let file = pool.add_pager(pager);
    let int = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };
    let table = RowTable::create(
        &TableFiles::new(pool, file, Arc::new(MemoryLog::new())),
        &[int.clone(), int.clone(), int],
        TableOptions::default(),
    )
    .unwrap();
    for n in 0..rows {
        let value = |v: u64| Value::Exact(Decimal::new(i128::from(v), 0));
        table.insert(NO_TRANSACTION, vec![value(n), value(n % 10), value(n.div_euclid(64))]).unwrap();
    }
    table
}

/// Verifies: [DESIGN] RULES.md D31, statistics. A table of more than
/// twice `SAMPLED_ROWS` rows is sampled. Its rows are the count it keeps,
/// and its distinct values are scaled from the sample's, a column of every
/// value distinct near its rows and one of ten values ten. Its columns are
/// not bounded by the sample's least and greatest. A smaller table is read
/// whole, bounded. MC/DC of the choice takes rows past twice
/// `SAMPLED_ROWS` (sampled) against rows at most that (read whole).
#[test]
fn a_large_table_is_sampled_and_a_small_one_read_whole() {
    let rows = SAMPLED_ROWS * 2 + 10_000;
    let stats = table_of(rows).gather().unwrap();
    assert_eq!(stats.rows, rows);
    let (all, ten) = (&stats.columns[0], &stats.columns[1]);
    let near = (all.distinct / 70_000.0_f64 - 1.0_f64).abs();
    assert!(near < 0.1_f64, "{} distinct of every value", all.distinct);
    assert!((ten.distinct - 10.0_f64).abs() < 0.5_f64, "{} distinct of ten", ten.distinct);
    assert!(all.unbounded && ten.unbounded);
    // A value of the third is in one run of row ids alone. Counted as
    // seen once, the distinct values scale to the table's.
    let clustered = stats.columns[2].distinct / f64::from(u32::try_from(rows.div_euclid(64)).unwrap());
    assert!((clustered - 1.0_f64).abs() < 0.25_f64, "{} distinct of clustered values", stats.columns[2].distinct);
    assert!(stats.sample.as_ref().is_some_and(|s| s.rows().len() == crate::stats::sample::SAMPLE_ROWS));
    let small = table_of(1_000).gather().unwrap();
    assert_eq!(small.rows, 1_000);
    assert!(!small.columns[0].unbounded && !small.columns[1].unbounded, "read whole");
    assert_eq!(small.sample.as_ref().map(|s| s.rows().len()), Some(1_000));
}

/// Verifies: [DESIGN] RULES.md D1092, first statistics. A table made has
/// none until a pass is made. A table opened gathers them on the thread of
/// the plan that first asks, which is given them at once. Those asking
/// after are given the same, and no pass is made again. MC/DC of the pass
/// made by the asking takes a table opened with none (made) against one
/// not opened, and one with some.
#[test]
fn a_table_opened_gathers_its_first_statistics_as_a_plan_asks() {
    let table = table_of(1_000);
    assert!(table.statistics().is_none(), "a table made");
    assert_eq!(table.gathered.passes(), 0);
    table.gathered.gather_when_asked();
    let stats = table.statistics().expect("gathered by the asking");
    assert!(stats.rows().is_some_and(|rows| (rows - 1_000.0_f64).abs() < 0.5_f64));
    assert_eq!(table.gathered.passes(), 1);
    assert!(table.statistics().is_some());
    assert_eq!(table.gathered.passes(), 1, "made once");
}

/// Verifies: [DESIGN] RULES.md D3200. Asked as the maintenance on threads
/// of its own asks (`statistics_first`), a table made gathers its first
/// statistics on the thread of the plan that first asks once rows are
/// committed to it, and they count its rows. No pass is made again. A
/// regression test (R-TEST-7). Planned before the maintenance thread made
/// its pass, a table of rows had none, and an equality on it was taken to
/// keep a hundredth of its rows, none of a small table. MC/DC of the first
/// pass takes rows committed (made) against none, and asked so (made)
/// against asked as a plan under a policy run by the program. Once its
/// changes outnumber the rows of its last pass and REFRESH_ROWS more, the
/// asking plan makes the next pass too, and not before (D3202).
#[test]
fn a_table_made_gathers_its_first_statistics_once_rows_are_committed() {
    let empty = table_of(0);
    assert!(empty.statistics_first().is_none(), "no row committed");
    assert_eq!(empty.gathered.passes(), 0);
    let table = table_of(35);
    assert!(table.statistics().is_none(), "not asked so");
    let stats = table.statistics_first().expect("gathered by the asking");
    assert!(stats.rows().is_some_and(|rows| (rows - 35.0_f64).abs() < 0.5_f64));
    let value = Value::Exact(Decimal::new(7, 0));
    let equal = stats.selectivity(1, crate::value::CompOp::Eq, &value).unwrap();
    assert!((equal * 35.0_f64 - 3.5_f64).abs() < 0.6_f64, "about a tenth of the rows: {equal}");
    assert_eq!(table.gathered.passes(), 1);
    assert!(table.statistics_first().is_some());
    assert_eq!(table.gathered.passes(), 1, "made once");
    let number = |v: u64| Value::Exact(Decimal::new(i128::from(v), 0));
    let more = |rows: u64| {
        for n in 0..rows {
            table.insert(NO_TRANSACTION, vec![number(n), number(n % 10), number(0)]).unwrap();
        }
    };
    more(40);
    assert!(table.statistics_first().is_some());
    assert_eq!(table.gathered.passes(), 1, "40 changes of 35 rows: not past REFRESH_ROWS more");
    more(60);
    assert!(table.statistics().and_then(|s| s.rows()).is_some_and(|rows| rows < 36.0_f64), "not asked so");
    let rows = table.statistics_first().and_then(|s| s.rows());
    assert!(rows.is_some_and(|rows| (rows - 135.0_f64).abs() < 0.5_f64), "outgrown, gathered by the asking: {rows:?}");
    assert_eq!(table.gathered.passes(), 2);
}

/// Verifies: [DESIGN] RULES.md D3202. A plan finding statistics outgrown
/// while another thread makes a pass makes none itself, waits on nothing
/// and takes no lock, planning by the statistics it has. While plans ask
/// so, a round of the maintenance leaves an outgrown pass to them, and
/// one asked to run now makes it. MC/DC of the round takes plans asking so
/// (left) against a plan asking as under a program's policy (made), and
/// `now` (made) against not.
#[test]
fn an_outgrown_pass_is_the_next_plans_and_no_plan_waits_for_one() {
    use std::sync::atomic::Ordering;
    let table = table_of(35);
    assert!(table.statistics_first().is_some());
    table.gathered.changed(1_000);
    table.gathered.earliest.store(0, Ordering::Relaxed);
    table.gathered.gathering.store(true, Ordering::Release);
    let stats = table.statistics_first().expect("the statistics it has");
    assert!(stats.rows().is_some_and(|rows| rows < 36.0_f64));
    assert_eq!(table.gathered.passes(), 1, "made none itself");
    assert!(table.gathered.first.try_lock().is_ok(), "took no lock");
    table.gathered.gathering.store(false, Ordering::Release);
    assert!(!table.gather_if_due(false), "left to the next plan");
    assert!(table.statistics().is_some(), "asked as under a program's policy");
    assert!(table.gather_if_due(false), "a round makes it");
    table.gathered.changed(1_000);
    assert!(table.statistics_first().is_some());
    assert_eq!(table.gathered.passes(), 3, "the plan made it");
    table.gathered.changed(10_000);
    assert!(table.gather_if_due(true), "asked to now");
}

/// Verifies: [DESIGN] RULES.md D3201. Statistics whose pass found no row
/// are not given while the table holds rows, as they would have every
/// comparison keep none. Once the table holds none again they are. A
/// regression test (R-TEST-7). An equality on a table of rows committed
/// after such a pass was estimated to keep none. MC/DC of the condition
/// takes no row found (the pass's) against some, and rows held against
/// none.
#[test]
fn statistics_of_no_row_are_not_given_of_a_table_holding_rows() {
    use std::sync::atomic::Ordering;
    let table = table_of(0);
    table.gather().unwrap();
    assert!(table.statistics().is_some(), "an empty table's");
    table.counted.live.store(5, Ordering::Release);
    assert!(table.statistics().is_none(), "holding rows the pass did not see");
    let full = table_of(5);
    full.gather().unwrap();
    assert!(full.statistics().is_some(), "a pass that found rows");
}

/// Verifies: [DESIGN] RULES.md D1158, D1092. A plan asking for a table
/// opened's first statistics while the maintenance thread makes that
/// pass waits for it and is given them, not planned without them.
/// Regression test (R-TEST-7). The asking plan saw the pass running,
/// marked its own tried and went on with none.
#[test]
fn a_plan_asking_during_the_maintenance_threads_first_pass_waits_for_it() {
    use std::sync::atomic::Ordering;
    let table = Arc::new(table_of(1_000));
    table.gathered.gather_when_asked();
    table.gathered.asked.store(true, Ordering::Release);
    // The statistics held, so the pass stops before keeping its own.
    let held = crate::sync::write(&table.gathered.stats).unwrap();
    let maintenance = Arc::clone(&table);
    let pass = std::thread::spawn(move || maintenance.gather_if_due(true));
    while !table.gathered.gathering.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    assert!(table.gathered.first.try_lock().is_err(), "the first pass holds what the asking plan waits on");
    let asking = Arc::clone(&table);
    let plan = std::thread::spawn(move || asking.statistics().is_some());
    drop(held);
    assert!(plan.join().unwrap(), "given the maintenance thread's pass");
    assert!(pass.join().unwrap());
    assert_eq!(table.gathered.passes(), 1, "made once");
}

/// Verifies: [DESIGN] RULES.md D381. A pass notes of each column at how
/// many passes in a row its greatest value rose. A column growing with
/// insertion is so known after two, and one that did not rise is not. A
/// pass finding the same greatest value keeps the count. The statistics
/// read after rows are written answer by the change, a range past the
/// greatest value keeping the share written since.
#[test]
fn a_column_rising_at_each_pass_is_known_to_grow() {
    let table = table_of(1_000);
    let value = |v: u64| Value::Exact(Decimal::new(i128::from(v), 0));
    let first = table.gather().unwrap();
    assert_eq!(first.columns[0].rises, 0);
    for round in 1..=2_u64 {
        for n in 0..100 {
            table.insert(NO_TRANSACTION, vec![value(round * 10_000 + n), value(n % 10), value(0)]).unwrap();
        }
        let stats = table.gather().unwrap();
        assert_eq!(stats.columns[0].rises, u8::try_from(round).unwrap());
        assert_eq!(stats.columns[1].rises, 0, "its greatest value did not rise");
    }
    assert_eq!(table.gather().unwrap().columns[0].rises, 2, "a pass finding the same greatest keeps the count");
    for n in 0..120 {
        table.insert(NO_TRANSACTION, vec![value(30_000 + n), value(1), value(0)]).unwrap();
    }
    let read = table.statistics().unwrap();
    let past = read.selectivity(0, crate::value::CompOp::Gt, &value(25_000)).unwrap();
    assert!((past - 0.1_f64).abs() < 0.001_f64, "the share written since: {past}");
}

/// Verifies: [DESIGN] RULES.md D31, statistics. A sampled pass reads
/// each run of row ids with a chance of `SAMPLED_ROWS` in the table's
/// rows, the same runs each time, so it reads about `SAMPLED_ROWS`
/// rows however large the table.
#[test]
fn a_sampled_pass_reads_runs_with_a_fixed_chance() {
    for rows in [300_000_u64, 3_000_000] {
        let runs = rows.div_euclid(CHUNK_IDS);
        let taken = (0..runs).filter(|&chunk| sampled(chunk, rows)).count();
        let read = u64::try_from(taken).unwrap() * CHUNK_IDS;
        let share = f64::from(u32::try_from(read).unwrap()) / 30_000.0_f64;
        assert!((share - 1.0_f64).abs() < 0.15_f64, "{read} rows read of {rows}");
        assert_eq!(taken, (0..runs).filter(|&chunk| sampled(chunk, rows)).count(), "the same runs");
    }
    assert!((0..100).all(|chunk| sampled(chunk, SAMPLED_ROWS)), "a table no larger than the sample: every run");
}

/// Verifies: [DESIGN] RULES.md D407. A table changed past the share of
/// its rows is due, but its pass waits for the spacing after the last.
/// Changed past its rows, and REFRESH_ROWS more, it does not wait. Once
/// the spacing is past it may be made. MC/DC of the spacing takes waited
/// (made) against not waited (waits), and changes past the rows (made)
/// against not past.
#[test]
fn a_pass_waits_its_spacing_unless_the_table_changed_past_its_rows() {
    let gathered = super::Gathered::new(super::Refresh::default());
    gathered.rows.store(1_000, std::sync::atomic::Ordering::Relaxed);
    gathered.earliest.store(u64::MAX, std::sync::atomic::Ordering::Relaxed);
    gathered.changed(200);
    assert!(gathered.due() && !gathered.spaced(), "past the share, not spaced");
    gathered.changed(900);
    assert!(gathered.spaced(), "past the rows and REFRESH_ROWS");
    let fresh = super::Gathered::new(super::Refresh::default());
    fresh.rows.store(1_000, std::sync::atomic::Ordering::Relaxed);
    fresh.changed(200);
    assert!(fresh.due() && fresh.spaced(), "spaced");
    fresh.spaced_after(std::time::Duration::from_secs(3_600));
    assert!(fresh.due() && !fresh.spaced(), "after a pass of an hour");
}

/// Verifies: [DESIGN] RULES.md D473, statistics on demand. A table
/// changed past the share of its rows whose statistics no plan read is
/// not gathered by the maintenance job, though asked to now it is. Read by
/// a plan, its next due pass is made, and the pass clears the mark. MC/DC
/// of the gate takes read (made) against not read (not made), and `now`
/// (made) against not.
#[test]
fn statistics_no_plan_reads_are_not_gathered() {
    let table = table_of(1_000);
    table.gather().unwrap();
    // Spaced from the last pass at once, so only the gate holds a pass
    // back.
    let spaced = || table.gathered.earliest.store(0, std::sync::atomic::Ordering::Relaxed);
    spaced();
    table.gathered.changed(500);
    assert!(!table.gather_wanted() && !table.gather_if_due(false), "no plan read them");
    assert!(table.statistics().is_some());
    assert!(table.gather_wanted() && table.gather_if_due(false), "read since the last pass");
    spaced();
    table.gathered.changed(500);
    assert!(!table.gather_if_due(false), "the pass cleared the mark");
    assert!(table.gather_if_due(true), "asked to now");
}

/// Verifies: [DESIGN] RULES.md D473. A planning reading statistics marks
/// them read once, and plans reading them again leave the mark set. A pass
/// clears it and the next reading sets it again.
#[test]
fn statistics_read_again_keep_their_mark() {
    let table = table_of(100);
    table.gather().unwrap();
    let read = || table.gathered.read.load(std::sync::atomic::Ordering::Acquire);
    assert!(!read(), "cleared by the pass");
    for _ in 0..3_u8 {
        assert!(table.statistics().is_some());
        assert!(read(), "read since the pass");
    }
    table.gather().unwrap();
    assert!(!read());
    assert!(table.statistics().is_some() && read());
}
