//! Unit tests of the undo store's batches, on the log of `hooked.rs`. They
//! cover versions read wherever their batch is, the log truncated by
//! batch, and a batch that cannot be written. They cover a truncation
//! racing an append, alone or in batches, and batches fitted to a page.
//! They cover batches written kept in memory within the budget's share,
//! read from the log past it, and read on many threads. And they cover
//! batches gathered by stripe, with their pins counted by batch (RULES.md
//! D873).

use super::hooked::{Hooked, shared};
use super::*;

/// Version `n`, its number ten times over.
fn version(n: u32) -> Vec<u8> {
    n.to_le_bytes().repeat(10)
}

/// Verifies: [DESIGN] RULES.md D31, the undo store's batches. Versions are
/// gathered into a record of the log once they hold the batch's bytes, so
/// a hundred versions of forty bytes make few records. Each is read back,
/// from the batch being gathered or from the log, as it was appended. A
/// store of no batches writes each version alone.
#[test]
fn batched_versions_read_back_as_appended() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    let at: Vec<Lsn> = (0_u32..100_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!(log.records(), 10, "ten versions of forty bytes to a batch of 400");
    for (n, pos) in (0_u32..100_u32).zip(&at) {
        assert_eq!(store.read(*pos).unwrap().to_vec(), version(n), "{n}");
    }
    let gathering = store.append(&version(100)).unwrap();
    assert_eq!((log.records(), store.read(gathering).unwrap().to_vec()), (10, version(100)), "read while gathered");
    let alone = UndoStore::new(shared(&log));
    let one = alone.append(&version(7)).unwrap();
    assert_eq!((log.records(), alone.read(one).unwrap().to_vec()), (11, version(7)));
}

/// Verifies: [DESIGN] RULES.md D31. The log is truncated before the oldest
/// batch a pinned version is in, and the batches before it are forgotten,
/// so a version of one is read no more (SQLCODE -916). A store with nothing
/// pinned lets the whole log go.
#[test]
fn batches_go_once_nothing_in_them_is_pinned() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    let at: Vec<Lsn> = (0_u32..50_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    for done in at.iter().take(25) {
        store.release(*done);
    }
    store.truncate().unwrap();
    assert_eq!(store.read(at[5]).err().map(|e| e.code), Some(Code::Corrupt), "its batch forgotten");
    assert_eq!(store.read(at[25]).unwrap().to_vec(), version(25), "the oldest pinned");
    assert_eq!(store.pinned(), 25);
    at.iter().skip(25).for_each(|done| store.release(*done));
    store.truncate().unwrap();
    store.truncate().unwrap();
    assert_eq!((store.pinned(), store.read(at[49]).err().map(|e| e.code)), (0, Some(Code::Corrupt)));
}

/// Verifies: [DESIGN] RULES.md D31. A batch the log cannot write fails the
/// append that filled it, whose version is not kept for it. The batch's
/// other versions are read still, from memory, and the store goes on.
#[test]
fn a_batch_that_cannot_be_written_stays_readable() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    let earlier: Vec<Lsn> = (0_u32..9_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    log.failing.store(true, Ordering::Relaxed);
    assert_eq!(store.append(&version(9)).err().map(|e| e.code), Some(Code::Io));
    assert_eq!(store.pinned(), 9, "the failed one's not kept");
    log.failing.store(false, Ordering::Relaxed);
    for (n, pos) in (0_u32..9_u32).zip(&earlier) {
        assert_eq!(store.read(*pos).unwrap().to_vec(), version(n), "{n}");
    }
    let next = store.append(&version(10)).unwrap();
    assert_eq!(store.read(next).unwrap().to_vec(), version(10));
}

/// Verifies: [DESIGN] RULES.md D31. A version appended to a store of no
/// batches while it is truncated, with nothing pinned, is kept. The log's
/// end the truncation goes to is read where no append can fall between it
/// and the pins.
///
/// Regression test (R-TEST-7). The end was read once the pins' lock was
/// let go, so a version appended and pinned in between was before it, and
/// removed. A rollback then could not find it (SQLCODE -916).
#[test]
fn a_version_appended_while_the_store_is_truncated_is_kept() {
    let log = Arc::new(Hooked::default());
    let store = Arc::new(UndoStore::new(shared(&log)));
    let first = store.append(&version(0)).unwrap();
    store.release(first);
    let appended = Arc::new(Mutex::new(None));
    let (meddler, slot) = (Arc::clone(&store), Arc::clone(&appended));
    *lock_builtin(&log.on_end) = Some(Box::new(move || {
        // Where the race would fall, an append, if the pins are not held.
        let free = meddler.pinned.try_lock().is_ok();
        if free {
            *lock_builtin(&slot) = Some(meddler.append(&version(1)).unwrap());
        }
    }));
    store.truncate().unwrap();
    let taken = lock_builtin(&appended).take();
    let at = taken.unwrap_or_else(|| store.append(&version(1)).unwrap());
    assert_eq!(store.read(at).unwrap().to_vec(), version(1), "pinned, so kept");
    assert_eq!(store.read(first).err().map(|e| e.code), Some(Code::Corrupt), "released, so gone");
}

/// Verifies: [DESIGN] RULES.md D31. In a batched store, a batch appended
/// and written while the store is truncated, with nothing pinned, is kept.
/// The log's end the truncation goes to is read under the batches' lock,
/// where no batch can be taken and written between it and the pins.
///
/// Regression test (R-TEST-7). The end was read once that lock was let
/// go, so a batch written in between was before it, and removed. A reader
/// of a version pinned in it could not find it (SQLCODE -916).
#[test]
fn a_batch_appended_while_the_batched_store_is_truncated_is_kept() {
    let log = Arc::new(Hooked::default());
    let store = Arc::new(UndoStore::batched(shared(&log), 1));
    let first = store.append(&version(0)).unwrap();
    store.release(first);
    let meddler = Arc::clone(&store);
    let (tell, told) = std::sync::mpsc::channel();
    let appender = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&appender);
    *lock_builtin(&log.on_end) = Some(Box::new(move || {
        // Where the race would fall, an append on another thread, done at
        // once if the batches' lock is free, else once it is.
        let writer = std::thread::spawn(move || {
            let at = meddler.append(&version(1)).unwrap();
            let _ = tell.send(());
            at
        });
        let _ = told.recv_timeout(std::time::Duration::from_millis(300));
        *lock_builtin(&slot) = Some(writer);
    }));
    store.truncate().unwrap();
    let writer = lock_builtin(&appender).take().unwrap();
    let at = writer.join().unwrap();
    assert_eq!(store.read(at).unwrap().to_vec(), version(1), "pinned, so kept");
    assert_eq!(store.read(first).err().map(|e| e.code), Some(Code::Corrupt), "released, so gone");
}

/// Verifies: [DESIGN] RULES.md D31. A batch whose record is in the log,
/// not yet recorded as written, is kept by a truncation then, as a
/// version pinned in it may be read.
///
/// Regression test (R-TEST-7). The truncation went to the log's end, past
/// the record of a batch being written, and removed it.
#[test]
fn a_batch_being_written_while_the_store_is_truncated_is_kept() {
    let log = Arc::new(Hooked::default());
    let store = Arc::new(UndoStore::batched(shared(&log), 1));
    let first = store.append(&version(0)).unwrap();
    let meddler = Arc::clone(&store);
    *lock_builtin(&log.on_append) = Some(Box::new(move || {
        meddler.release(first);
        meddler.truncate().unwrap();
    }));
    let second = store.append(&version(1)).unwrap();
    assert_eq!(log.records(), 1, "the first batch removed, the second kept");
    assert_eq!(store.read(second).unwrap().to_vec(), version(1));
    assert_eq!(store.read(first).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] RULES.md D31, D49. A fitted store writes a batch
/// before the next version would carry its record past its bytes, so
/// every record fits them. Ten versions of forty bytes, each with its
/// length, and the count make a record of 444 bytes. So a fit of 444 takes
/// ten to a record and one of 443 nine. A version longer than the fit is a
/// batch alone. Each is read back as appended.
#[test]
fn fitted_batches_stay_within_their_bytes() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::fitted(shared(&log), 444);
    let at: Vec<Lsn> = (0_u32..21_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!(log.records(), 2, "ten to a record, the 21st gathered");
    assert_eq!(log.sizes(), [444_usize, 444_usize]);
    for (n, pos) in (0_u32..21_u32).zip(&at) {
        assert_eq!(store.read(*pos).unwrap().to_vec(), version(n), "{n}");
    }
    let tighter = Arc::new(Hooked::default());
    let nine = UndoStore::fitted(shared(&tighter), 443);
    for n in 0_u32..10_u32 {
        nine.append(&version(n)).unwrap();
    }
    assert_eq!(tighter.records(), 1, "nine to a record, the tenth gathered");
    let lengthy = nine.append(&[7_u8; 1000]).unwrap();
    let after = nine.append(&version(11)).unwrap();
    assert_eq!(tighter.records(), 3, "the tenth's batch, then the long one alone");
    assert_eq!((nine.read(lengthy).unwrap().to_vec(), nine.read(after).unwrap().to_vec()), (vec![7_u8; 1000], version(11)));
}

/// Verifies: [DESIGN] RULES.md D31. The last `CACHED` batches read from
/// the log are kept, so versions of each are read again from memory, each
/// as it was appended, its bytes where its batch's record holds them. A
/// batch read past them forgets the one read from the log longest ago,
/// which is then read from the log again.
#[test]
fn batches_read_are_kept_the_last_few() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    let at: Vec<Lsn> = (0_u32..120_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    let batches = u32::try_from(CACHED).unwrap() + 1;
    let first_of = |batch: u32| batch * 10;
    for batch in 0..batches - 1 {
        assert_eq!(&*store.read(at[usize::try_from(first_of(batch)).unwrap()]).unwrap(), version(first_of(batch)));
    }
    assert_eq!(log.reads.load(Ordering::Relaxed), CACHED, "one read of each batch");
    for (n, pos) in (0_u32..).zip(&at).take(usize::try_from((batches - 1) * 10).unwrap()) {
        assert_eq!(&*store.read(*pos).unwrap(), version(n), "{n}, from memory");
    }
    assert_eq!(log.reads.load(Ordering::Relaxed), CACHED, "no read again");
    let past = usize::try_from(first_of(batches - 1)).unwrap();
    assert_eq!(&*store.read(at[past]).unwrap(), version(first_of(batches - 1)));
    assert_eq!(&*store.read(at[1]).unwrap(), version(1), "the first batch read again");
    assert_eq!(&*store.read(at[21]).unwrap(), version(21), "the third, still kept");
    assert_eq!(log.reads.load(Ordering::Relaxed), CACHED + 2);
}

/// The bytes a batch of ten versions of forty bytes holds kept, its record
/// of 444 bytes and ten spans.
const KEPT_BATCH: usize = 444 + 10 * 16;

/// A store of batches of 400 bytes over `log`, kept within a budget of
/// `limit` bytes, and the budget.
fn kept_in(log: &Arc<Hooked>, limit: usize) -> (UndoStore, Arc<MemoryBudget>) {
    let budget = MemoryBudget::new(limit);
    (UndoStore::batched(shared(log), 400).in_budget(&budget).unwrap(), budget)
}

/// Verifies: [DESIGN] RULES.md D746. A store in a budget keeps each batch it
/// writes in memory, so every version is read back without a read of the
/// log, each as appended. What it keeps is reserved of the budget, and
/// given back as a truncation forgets the batches. It stands planned at its
/// share of the budget, however many batches it keeps (D1159).
#[test]
fn batches_written_are_kept_until_truncated() {
    let log = Arc::new(Hooked::default());
    let (store, budget) = kept_in(&log, 1 << 30);
    assert_eq!((budget.standing(), budget.planned()), (0, (1_usize << 30_u32) >> 4_u32), "planned at its bound, none kept");
    let at: Vec<Lsn> = (0_u32..100_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    for (n, pos) in (0_u32..100_u32).zip(&at) {
        assert_eq!(&*store.read(*pos).unwrap(), version(n), "{n}");
    }
    assert_eq!((log.records(), log.reads.load(Ordering::Relaxed)), (10, 0), "every batch read from memory");
    assert_eq!((store.kept_bytes(), budget.reserved()), (10 * KEPT_BATCH, 10 * KEPT_BATCH));
    assert_eq!((budget.standing(), budget.planned()), (10 * KEPT_BATCH, (1_usize << 30_u32) >> 4_u32), "the same planned, ten kept");
    at.iter().take(55).for_each(|done| store.release(*done));
    store.truncate().unwrap();
    assert_eq!((store.kept_bytes(), budget.reserved()), (5 * KEPT_BATCH, 5 * KEPT_BATCH), "five batches forgotten");
    assert_eq!(store.read(at[3]).err().map(|e| e.code), Some(Code::Corrupt));
    assert_eq!(&*store.read(at[55]).unwrap(), version(55));
    at.iter().skip(55).for_each(|done| store.release(*done));
    store.truncate().unwrap();
    assert_eq!((store.kept_bytes(), budget.reserved()), (0, 0));
}

/// Verifies: [DESIGN] RULES.md D746, the bound on batches kept. Past the
/// budget's share the oldest go first, and a version of one gone is read
/// from the log, as appended. The newest are read from memory still. MC/DC
/// of the bound's decision takes its first condition, the share passed
/// with the budget not refusing.
#[test]
fn batches_past_the_bound_are_read_from_the_log() {
    let log = Arc::new(Hooked::default());
    let (store, budget) = kept_in(&log, 16 * 3 * KEPT_BATCH);
    let at: Vec<Lsn> = (0_u32..100_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!((store.kept_bytes(), budget.reserved()), (3 * KEPT_BATCH, 3 * KEPT_BATCH), "the newest three");
    for (n, pos) in (0_u32..100_u32).zip(&at).skip(70) {
        assert_eq!(&*store.read(*pos).unwrap(), version(n), "{n}");
    }
    assert_eq!(log.reads.load(Ordering::Relaxed), 0, "the newest from memory");
    for (n, pos) in (0_u32..70_u32).zip(&at) {
        assert_eq!(&*store.read(*pos).unwrap(), version(n), "{n}");
    }
    assert_eq!(log.reads.load(Ordering::Relaxed), 7, "each batch gone read once");
}

/// Verifies: [DESIGN] RULES.md D746, D38. A budget that refuses what the
/// batches kept would reserve keeps none, within the share all the same,
/// and every version is read from the log. MC/DC of the bound's decision
/// takes its second condition, the share not passed with the budget
/// refusing.
#[test]
fn a_budget_refusing_keeps_no_batch() {
    let log = Arc::new(Hooked::default());
    let (store, budget) = kept_in(&log, 1 << 20);
    let _taken = budget.reserve((1 << 20) - 300, "another cache").unwrap();
    let at: Vec<Lsn> = (0_u32..30_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!(store.kept_bytes(), 0);
    for (n, pos) in (0_u32..30_u32).zip(&at) {
        assert_eq!(&*store.read(*pos).unwrap(), version(n), "{n}");
    }
    assert_eq!(log.reads.load(Ordering::Relaxed), 3);
}

/// Verifies: [DESIGN] RULES.md D745. Readers on many threads read versions
/// from memory while appends fill batches and truncations forget them, and
/// each reads every version it holds pinned as it was appended.
#[test]
fn readers_read_while_batches_are_written_and_forgotten() {
    let log = Arc::new(Hooked::default());
    let (store, _budget) = kept_in(&log, 16 * 4 * KEPT_BATCH);
    let store = Arc::new(store);
    let readers: Vec<_> = (0_u32..4_u32)
        .map(|t| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for round in 0_u32..50_u32 {
                    let n = t * 1000 + round;
                    let at: Vec<Lsn> = (0..10).map(|k| store.append(&version(n * 10 + k)).unwrap()).collect();
                    for (k, pos) in (0_u32..).zip(&at) {
                        assert_eq!(&*store.read(*pos).unwrap(), version(n * 10 + k));
                    }
                    for done in &at {
                        store.release(*done);
                    }
                    store.truncate().unwrap();
                }
            })
        })
        .collect();
    for r in readers {
        r.join().unwrap();
    }
    assert_eq!(store.pinned(), 0);
}

/// What `work` gives, run on a thread whose stripe is not this thread's.
fn apart<T: Send>(work: impl Fn() -> T + Sync) -> T {
    let mine = Stripes::of_thread();
    loop {
        let done = std::thread::scope(|scope| scope.spawn(|| (Stripes::of_thread() != mine).then(&work)).join().unwrap());
        if let Some(done) = done {
            return done;
        }
    }
}

/// Verifies: [DESIGN] RULES.md D873. A version appended to a batch its
/// stripe is gathering takes no lock the whole store shares. A thread
/// whose batch has begun appends, and reads back, though another holds the
/// store's batches and its pins.
#[test]
fn an_append_to_a_batch_begun_takes_no_lock_of_the_store() {
    let log = Arc::new(Hooked::default());
    let store = Arc::new(UndoStore::batched(shared(&log), 4000));
    let (begun, first) = std::sync::mpsc::channel();
    let (go, held) = std::sync::mpsc::channel::<()>();
    let (done, finished) = std::sync::mpsc::channel();
    let appender = Arc::clone(&store);
    std::thread::spawn(move || {
        let mut at = vec![appender.append(&version(0)).unwrap()];
        begun.send(()).unwrap();
        held.recv().unwrap();
        at.extend((1_u32..6_u32).map(|n| appender.append(&version(n)).unwrap()));
        let read: Vec<Vec<u8>> = at.iter().map(|pos| appender.read(*pos).unwrap().to_vec()).collect();
        done.send(read).unwrap();
    });
    first.recv().unwrap();
    let (batches, pinned) = (lock_builtin(&store.batches), lock_builtin(&store.pinned));
    go.send(()).unwrap();
    let read = finished.recv_timeout(std::time::Duration::from_secs(5));
    drop((batches, pinned));
    assert_eq!(read.ok(), Some((0_u32..6_u32).map(version).collect::<Vec<_>>()), "the append waited on the store");
    assert_eq!((store.pinned(), log.records()), (6, 0), "each pinned by its batch's count, none written yet");
}

/// Verifies: [DESIGN] RULES.md D873. A batch's pins are counted by its
/// versions released, each once. A position released twice counts once, so
/// a batch written goes with the release of its last version and not
/// before, and a release of a version of a batch gone changes nothing.
#[test]
fn a_batch_goes_with_its_last_version_released_once() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    let at: Vec<Lsn> = (0_u32..10_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!((log.records(), store.pinned()), (1, 10));
    store.release(at[0]);
    store.release(at[0]);
    at.iter().take(9).for_each(|done| store.release(*done));
    store.truncate().unwrap();
    assert_eq!(store.pinned(), 1, "nine released, one of them twice");
    assert_eq!((log.records(), store.read(at[9]).unwrap().to_vec()), (1, version(9)), "kept for its last version");
    store.release(at[9]);
    store.truncate().unwrap();
    assert_eq!((log.records(), store.pinned()), (0, 0));
    assert_eq!(store.read(at[9]).err().map(|e| e.code), Some(Code::Corrupt));
    store.release(at[3]);
    assert_eq!(store.pinned(), 0, "its batch is gone");
}

/// Verifies: [DESIGN] RULES.md D873. Each stripe gathers a batch of its
/// own, and the log is truncated before the oldest batch holding a pinned
/// version, gathered or written. A batch one stripe gathers and never
/// fills holds the batches written after it while a version of it is
/// pinned, and holds nothing back once they are all released. It is then
/// given up, and the stripe's next version begins another.
#[test]
fn a_batch_a_stripe_gathers_holds_the_log_only_while_it_is_pinned() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    let idle: Vec<Lsn> = apart(|| (0_u32..3_u32).map(|n| store.append(&version(n)).unwrap()).collect());
    let filled: Vec<Lsn> = (10_u32..30_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!(log.records(), 2, "this stripe's two batches written, the other's still gathered");
    for done in &filled {
        store.release(*done);
    }
    store.truncate().unwrap();
    assert_eq!(store.read(idle[2]).unwrap().to_vec(), version(2), "pinned, though its batch is older than those written");
    assert_eq!(store.pinned(), 3);
    assert_eq!(log.records(), 2, "and so are the batches written after it");
    for done in &idle {
        store.release(*done);
    }
    store.truncate().unwrap();
    assert_eq!((log.records(), store.pinned()), (0, 0), "nothing held back by the batch never filled");
    assert_eq!(store.read(idle[0]).err().map(|e| e.code), Some(Code::Corrupt), "given up");
    let again = apart(|| store.append(&version(50)).unwrap());
    assert_eq!(store.read(again).unwrap().to_vec(), version(50), "another begun reads back");
}

/// Verifies: [DESIGN] RULES.md D1546. A table opened again over a new
/// life of its undo store has rows whose newest versions name positions
/// of the earlier life's store. A row changed in the new life is walked
/// back to the version it replaced and no further, as a dropped table
/// walks it, and a reader before the new life is told the older version
/// is not in the store, SQLCODE -916, never given one of the new life.
///
/// Regression (RULES.md R-TEST-7). Each life of the store gives its
/// positions from the first again. The new life's first version was the
/// row's newest of the earlier life, which named the earlier life's first
/// position, so it named itself, and a dropped table's walk of the row
/// never ended.
#[test]
fn a_new_life_of_the_undo_store_is_never_read_for_an_earlier_one() {
    use crate::disk::buffer::{BufferPool, Clock};
    use crate::engine::rows::mvcc::Reader;
    use crate::engine::rows::{NO_TRANSACTION, RowTable, TableFiles, TableOptions, key};
    use crate::storage::TableStorage;
    use crate::value::{DataType, Value};
    let scratch = turborel_test_support::Scratch::new("unit-lives");
    let (path, crc) = (scratch.path("rows"), Arc::new(crate::hash::crc::Crc::new(crate::hash::crc::CRC32_ISCSI).unwrap()));
    let pager =
        crate::disk::pager::Pager::create(&crate::disk::io::OsFileSystem, &path, crc, crate::disk::encoding::Pipeline::none(), 4096);
    let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
    let file = pool.add_pager(Arc::new(pager.unwrap()));
    let types = [DataType::character(5)];
    let row = |v: &str| vec![Value::Char(v.into())];
    let files = TableFiles::new(pool, file, Arc::new(crate::log::MemoryLog::new()));
    let table = RowTable::create(&files, &types, TableOptions::default()).unwrap();
    let id = table.insert(NO_TRANSACTION, row("v0   ")).unwrap();
    let change = |of: &RowTable, (tx, at): (u64, u64), value: &str| {
        of.begin(tx, at - 1).unwrap();
        of.update(tx, id, row(value)).unwrap();
        of.commit(tx, at);
        of.settle(tx);
    };
    change(&table, (10, 5), "v5   ");
    let undo = UndoStore::new(Arc::new(crate::log::MemoryLog::new()));
    undo.begin_life(6);
    let later = TableFiles { undo: Arc::new(undo), statuses: Arc::default(), ..files.clone() };
    let reopened = RowTable::open(&later, table.meta(), &types, TableOptions::default()).unwrap();
    change(&reopened, (20, 7), "v7   ");
    let newest = reopened.tree.get(&key(id)).unwrap().unwrap();
    let replaced = later.undo().read(Version::parse(&newest).unwrap().older.unwrap()).unwrap();
    assert_eq!(Version::parse(&replaced).unwrap().maker, Maker::Committed(5), "the earlier life's newest, appended");
    assert_eq!(reopened.free_versions(id, Held::from(newest.clone()), later.undo().given()).map_err(|e| e.code), Ok(()));
    let read = |snapshot| reopened.visible_in(&newest, Reader::At { tx: 30, snapshot }).map(|r| r.map(|seen| seen.to_vec()));
    assert_eq!(read(4).err().map(|e| e.code), Some(Code::Corrupt), "before the new life");
    let found = read(6).unwrap().unwrap();
    assert_eq!(reopened.decode(id, &found, None).unwrap()[0].to_string(), "v5   ", "the version it replaced");
}

/// Verifies: [DESIGN] RULES.md D1628, D31, a fixed defect. An undo store
/// over a file log of small segments begun two before the 2^24th, where
/// a position's segment bits once ended, gives versions positions that
/// rise past it, and reads each back. A store of no batches gives a
/// version its record's position. With 24 bits of segment the positions
/// there wrapped below the first segment's, and the versions were not
/// found, so this failed without the fix.
#[test]
fn versions_past_the_two_to_the_twenty_fourth_undo_segment_read_back() {
    use crate::disk::io::{Durability, FileSystem};
    use crate::log::{FileLog, FileLogOptions};
    let fs: Arc<dyn FileSystem> = Arc::new(crate::disk::memory::MemoryFileSystem::new());
    let crc = Arc::new(crate::hash::crc::Crc::new(crate::hash::crc::CRC32_ISCSI).unwrap());
    let options = FileLogOptions { segment_size: 4096, durability: Durability::None, ..FileLogOptions::default() };
    let log = FileLog::create_at(fs, std::path::Path::new("/undo"), (crc, options), (1 << 24) - 2).unwrap();
    let store = UndoStore::new(Arc::new(log));
    let at: Vec<Lsn> = (0_u32..400_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "positions rise: {:?}", at.last());
    for (n, pos) in (0_u32..400_u32).zip(&at) {
        assert_eq!(store.read(*pos).unwrap().to_vec(), version(n), "{n}");
    }
}

/// Verifies: [DESIGN] RULES.md D1628. A batched store gives versions of
/// its last batch number a position holds, 2^48 - 1, positions that rise,
/// and reads them back. It then refuses a version that would begin a batch
/// past it with SQLCODE -915, rather than give a position another holds.
#[test]
fn no_batch_is_begun_past_the_last_a_position_holds() {
    let log = Arc::new(Hooked::default());
    let store = UndoStore::batched(shared(&log), 400);
    lock_builtin(&store.batches).number = LAST_BATCH;
    let at: Vec<Lsn> = (0_u32..10_u32).map(|n| store.append(&version(n)).unwrap()).collect();
    assert_eq!(log.records(), 1, "the last batch written");
    assert!(at.windows(2).all(|w| w[0] < w[1]) && at[0].0 >> 16_u32 == LAST_BATCH, "{at:?}");
    for (n, pos) in (0_u32..10_u32).zip(&at) {
        assert_eq!(store.read(*pos).unwrap().to_vec(), version(n), "{n}");
    }
    assert_eq!(store.append(&version(10)).err().map(|e| e.code), Some(Code::Io));
}
