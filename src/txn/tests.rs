//! Unit tests of the transaction coordinator. They test that commit and
//! rollback reach the storage each participant joined. They test snapshots,
//! the horizon, and reading at a snapshot for each statement (RULES.md D29).

use super::*;
use crate::catalog::MemoryCatalog;
use crate::db::State;
use crate::error::{Code, SqlState};
use crate::log::{Log, Lsn};
use crate::value::Spelled;

/// Verifies: [DESIGN] commit and rollback reach the storage each
/// participant joined, not the one its table's name finds. A row written
/// in a table whose name the definitions do not have is committed there,
/// or rolled back. Ids go on, and no transaction is left open.
#[test]
fn participants_end_where_they_joined() {
    let st = State::with_builtins(Box::new(MemoryCatalog::default()));
    let name = QualifiedName { auth: "A".into(), ident: "T".into() };
    let engine = crate::engine::rows::RowStore::in_memory(crate::engine::rows::TableOptions::default());
    let column = crate::catalog::ColumnDesc {
        name: "K".into(),
        data_type: crate::value::DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric },
        not_null: false,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    };
    let desc = crate::catalog::TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name.clone(),
        columns: vec![column],
        constraints: vec![],
        engine: "rowstore".into(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
    };
    let storage: Arc<dyn crate::storage::TableStorage> = Arc::from(crate::storage::StorageEngine::create_table(&engine, &desc).unwrap());
    let visible = |table: &Arc<dyn crate::storage::TableStorage>| {
        let reader = st.begin();
        table.begin(reader.id, reader.snapshot()).unwrap();
        let n = Arc::clone(table).scan(reader.id, &[0]).count();
        table.commit(reader.id, reader.snapshot());
        n
    };
    for (commits, rows) in [(true, 1), (false, 1)] {
        let tx = st.begin();
        storage.begin(tx.id, tx.snapshot()).unwrap();
        lock_builtin(&tx.state).joined.push(Joined { table: Arc::new(name.clone()), storage: Arc::clone(&storage) });
        lock_builtin(&tx.state).wrote = true;
        storage.insert(tx.id, vec![crate::value::Value::Null]).unwrap();
        if commits {
            st.commit(&tx).unwrap();
        } else {
            st.rollback(&tx).unwrap();
        }
        assert_eq!(visible(&storage), rows, "committed: {commits}");
        let next = st.begin();
        assert!(next.id > tx.id, "ids go on");
    }
    assert_eq!(st.tx.active(), 0);
}

/// Verifies: [DESIGN] RULES.md D29, stable snapshots. While a commit is
/// under way, transactions that begin read before its commit timestamp,
/// however late they begin. Once it has ended they read at it. The horizon
/// is the oldest open snapshot. It is counted once per transaction and
/// ended once, whether by `release` or by being dropped. With none open it
/// is the durable timestamp, and a commit that syncs nothing is durable as
/// it ends.
#[test]
fn snapshots_never_count_a_commit_under_way() {
    let shared = Arc::new(Transactions::default());
    let committing = shared.commit_timestamp();
    let (a, b) = (
        shared.begin(None, (LockWait::NoWait, Reading::Serializable, Arc::default()), UndoSpace::default()),
        shared.begin(None, (LockWait::NoWait, Reading::Serializable, Arc::default()), UndoSpace::default()),
    );
    assert!(a.snapshot() < committing.at && b.snapshot() == a.snapshot(), "the commit has not ended");
    let at = committing.at;
    drop(committing);
    let c = shared.begin(None, (LockWait::NoWait, Reading::Serializable, Arc::default()), UndoSpace::default());
    assert_eq!(c.snapshot(), at, "it has ended");
    assert_eq!(shared.horizon(), a.snapshot());
    a.release();
    a.release();
    assert_eq!(shared.horizon(), b.snapshot(), "b still holds it");
    drop(b);
    assert_eq!(shared.horizon(), c.snapshot());
    drop((a, c));
    assert_eq!(shared.horizon(), at, "none open: the durable timestamp");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §4.28] (RULES.md D29). A
/// transaction reading at a snapshot for each statement takes the stable
/// timestamp as a statement begins, while its session has no cursor open.
/// Its old snapshot no longer holds the horizon back. One reading at one
/// snapshot, or told a cursor is open, keeps its own. Its reads are checked
/// only while constraints are, and a serializable one's always are.
#[test]
fn a_statement_reads_at_a_snapshot_of_its_own() {
    let shared = Arc::new(Transactions::default());
    let begin = |reading| shared.begin(None, (LockWait::NoWait, reading, Arc::default()), UndoSpace::default());
    let (statement, snapshot, serializable) = (begin(Reading::Statement), begin(Reading::Snapshot), begin(Reading::Serializable));
    let first = statement.snapshot();
    drop(shared.commit_timestamp());
    for tx in [&statement, &snapshot, &serializable] {
        tx.begin_statement(|| true).unwrap();
    }
    assert!(statement.snapshot() > first, "a new snapshot");
    assert_eq!((snapshot.snapshot(), serializable.snapshot()), (first, first));
    drop(shared.commit_timestamp());
    statement.begin_statement(|| false).unwrap();
    assert_eq!(statement.snapshot(), first.saturating_add(1), "a cursor open");
    drop((snapshot, serializable));
    assert_eq!(shared.horizon(), statement.snapshot(), "the old snapshot released");
    assert!(!statement.read_mode().checked);
    statement.check_reads(true).unwrap();
    statement.check_reads(true).unwrap();
    assert!(statement.read_mode().checked, "while constraints are checked");
    statement.check_reads(false).unwrap();
    assert!(!statement.read_mode().checked);
    let strict = begin(Reading::Serializable);
    strict.check_reads(false).unwrap();
    assert!(strict.read_mode().checked, "always");
}

/// A log, in memory, that notes as each record is appended whether the
/// transaction it watches has its state locked, and drops the transaction
/// given it to end before the record is appended.
#[derive(Default)]
struct Watching {
    tx: OnceLock<std::sync::Weak<Txn>>,
    locked: Mutex<Vec<bool>>,
    ending: Mutex<Option<Txn>>,
    records: crate::log::MemoryLog,
}

impl Log for Watching {
    fn capabilities(&self) -> crate::log::LogCapabilities {
        self.records.capabilities()
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        drop(lock_builtin(&self.ending).take());
        if let Some(tx) = self.tx.get().and_then(std::sync::Weak::upgrade) {
            let locked = matches!(tx.state.try_lock(), Err(std::sync::TryLockError::WouldBlock));
            lock_builtin(&self.locked).push(locked);
        }
        self.records.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.records.sync(through)
    }
    fn read_from(&self, from: Lsn) -> crate::log::Records<'_> {
        self.records.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.records.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.records.end()
    }

    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.records.bytes_between(from, to)
    }
}

/// Verifies: [DESIGN] RULES.md R-ERR-4, D470. A transaction's state is not
/// locked while the log, a plug-in, appends its records. That holds for a
/// change's records held and then written by a checkpoint, and for the
/// record of its statement undone after.
/// A statement whose records are all held is undone with none written.
/// Regression test (R-TEST-7). The state was held locked across the
/// append of a statement undone.
#[test]
fn the_log_appends_with_no_lock_held() {
    let shared = Arc::new(Transactions::default());
    let log = Arc::new(Watching::default());
    let watched: Arc<dyn Log> = log.clone();
    let tx = Arc::new(shared.begin(Some(&watched), (LockWait::NoWait, Reading::Serializable, Arc::default()), UndoSpace::default()));
    log.tx.set(Arc::downgrade(&tx)).unwrap();
    tx.log_change(crate::log::record::Change::Abort { at: 0 }).unwrap();
    assert!(lock_builtin(&log.locked).is_empty(), "held, not written");
    shared.write_held().unwrap();
    tx.statement_undone();
    shared.write_held().unwrap();
    assert_eq!(*lock_builtin(&log.locked), [false, false]);
    tx.begin_statement(|| false).unwrap();
    tx.log_change(crate::log::record::Change::Abort { at: 0 }).unwrap();
    tx.statement_undone();
    shared.write_held().unwrap();
    assert_eq!(lock_builtin(&log.locked).len(), 2, "held and undone: nothing written");
}

/// Verifies: [DESIGN] RULES.md D25, D44, D470. A transaction whose records
/// a checkpoint wrote holds the log from its first until it ends, dropped.
/// One holding them unwritten, or none, holds nothing, and its end leaves
/// the other's held. What cancels an open transaction's statements is
/// found by its id, whichever shard holds it, as of the thread it began on,
/// until it ends.
#[test]
fn a_transactions_first_record_and_stop_last_until_it_ends() {
    let shared = Arc::new(Transactions::default());
    let log: Arc<dyn Log> = Arc::new(crate::log::MemoryLog::default());
    let origin = Arc::new(Origin::new(&shared, Some(&log), UndoSpace::default()));
    let begin = || origin.begin((LockWait::NoWait, Reading::Serializable, Arc::default()));
    let (writer, reader) = (begin(), begin());
    writer.log_change(crate::log::record::Change::Abort { at: 0 }).unwrap();
    assert!(shared.oldest_logged().is_none(), "held, not written");
    shared.write_held().unwrap();
    assert!(shared.oldest_logged().is_some(), "the writer's first");
    // Begun on threads of their own too, so their ids are on other
    // threads' stripes, and in other shards (RULES.md D844).
    let mut more: Vec<Txn> = (0_u32..8_u32).map(|_| begin()).collect();
    for _ in 0_u32..4_u32 {
        let on = Arc::clone(&origin);
        more.push(std::thread::spawn(move || on.begin((LockWait::NoWait, Reading::Serializable, Arc::default()))).join().unwrap());
    }
    for tx in [&writer, &reader].into_iter().chain(&more) {
        assert!(shared.stop_of(tx.id).is_some(), "open: found in its shard");
    }
    let (writer_id, reader_id) = (writer.id, reader.id);
    drop(reader);
    assert!(shared.oldest_logged().is_some(), "one that logged nothing leaves the writer's");
    assert!(shared.stop_of(reader_id).is_none(), "ended");
    drop(writer);
    assert_eq!(shared.oldest_logged(), None, "forgotten as the writer ended");
    assert!(shared.stop_of(writer_id).is_none());
    assert!(more.iter().all(|tx| shared.stop_of(tx.id).is_some()), "the others still open");
}

/// Verifies: [DESIGN] RULES.md D1505. A transaction begun at a snapshot
/// given reads at it, its stop found by its id until it ends, and changes
/// nothing; it holds the horizon at its snapshot. Once a horizon past a
/// snapshot was given, none begins there. MC/DC pair, a horizon given past
/// the snapshot against none.
#[test]
fn a_transaction_begun_at_a_snapshot_given_reads_there_alone() {
    let shared = Arc::new(Transactions::default());
    let origin = Arc::new(Origin::new(&shared, None, UndoSpace::default()));
    let beginning = || (LockWait::NoWait, Reading::Serializable, Arc::default());
    for _ in 0_u8..3 {
        let at = shared.clock.take_commit();
        shared.clock.end_commit(at);
        shared.clock.end_syncs(std::iter::once(at));
    }
    let given = origin.begin_at(2, beginning()).expect("no horizon was given");
    assert_eq!(given.snapshot(), 2);
    assert!(lock_builtin(&given.state).doomed.is_some(), "it changes nothing");
    assert!(shared.stop_of(given.id).is_some());
    assert_eq!(shared.clock.horizon(), 2, "held at its snapshot");
    let id = given.id;
    drop(given);
    assert!(shared.stop_of(id).is_none(), "ended");
    assert_eq!(shared.clock.horizon(), 3);
    assert!(origin.begin_at(2, beginning()).is_none(), "a horizon of 3 was given");
    assert!(origin.begin_at(3, beginning()).is_some());
}

/// The record of row `row` of a table deleted.
fn deletion(row: u64) -> crate::log::record::Change {
    let table = QualifiedName { auth: "A".into(), ident: "T".into() };
    crate::log::record::Change::Delete { table, generation: 0, row, before: Vec::new() }
}

/// The records `log` holds, in order, each as its transaction and whether
/// it is an abort record.
fn logged(log: &dyn Log) -> Vec<(TxId, bool)> {
    let types = crate::value::types::TypeRegistry::default();
    let read = |bytes: Vec<u8>| crate::log::record::Record::decode(&bytes, &types).unwrap();
    let records = log.read_from(Lsn(0)).map(|at| read(at.unwrap().1));
    records.map(|record| (record.tx, matches!(record.change, crate::log::record::Change::Abort { .. }))).collect()
}

/// Verifies: [X3.135-1986 §8.9]; [DESIGN] RULES.md D25, D470, D1250, a
/// transaction rolled back and kept after, as its session keeps it until
/// the rollback's call ends. The records it held are dropped as it rolls
/// back. So a checkpoint's write of what open transactions hold, made
/// before the transaction is dropped, writes none of them and notes no
/// first record the log would be kept from. One whose first record a
/// checkpoint wrote before has its abort record as its last. The records
/// it held since stay unwritten, and its first is forgotten as it is
/// dropped. Regression test (R-TEST-7). The records stayed in its buffer
/// until it was dropped, and a checkpoint between wrote them with no abort
/// record after. Recovery read them as of a transaction a crash
/// interrupted, and put its rows back over what was committed there since.
#[test]
fn a_rollback_leaves_no_record_for_a_checkpoint_to_write() {
    let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
    let log: Arc<dyn Log> = Arc::new(crate::log::MemoryLog::default());
    st.log = Some(Arc::clone(&log));
    let held = st.begin();
    held.log_change(deletion(1)).unwrap();
    st.rollback(&held).unwrap();
    st.tx.write_held().unwrap();
    assert!(logged(&*log).is_empty(), "held as it rolled back: no record of it is written after");
    assert_eq!(st.tx.oldest_logged(), None, "and none holds the log");
    let written = st.begin();
    written.log_change(deletion(2)).unwrap();
    st.tx.write_held().unwrap();
    written.log_change(deletion(3)).unwrap();
    st.rollback(&written).unwrap();
    st.tx.write_held().unwrap();
    assert_eq!(logged(&*log), [(written.id, false), (written.id, true)], "its abort record is its last");
    assert!(st.tx.oldest_logged().is_some(), "its first, until it is dropped");
    drop((held, written));
    assert_eq!(st.tx.oldest_logged(), None);
}

/// Verifies: [DESIGN] RULES.md D25, D470, D1250, a transaction dropped
/// while a checkpoint writes the records it holds, after the write took
/// them and before it notes their first. The record is written, and no
/// first is noted for a transaction that is over, so nothing holds the
/// log from it. Regression test (R-TEST-7). The drop found no first noted,
/// the write noted one after, and nothing forgot it. So every later
/// checkpoint's image started at that record, the log was kept from it,
/// and recovery read from it.
#[test]
fn a_transaction_dropped_as_its_records_are_written_holds_no_log() {
    let shared = Arc::new(Transactions::default());
    let log = Arc::new(Watching::default());
    let watched: Arc<dyn Log> = log.clone();
    let tx = shared.begin(Some(&watched), (LockWait::NoWait, Reading::Serializable, Arc::default()), UndoSpace::default());
    tx.log_change(deletion(1)).unwrap();
    *lock_builtin(&log.ending) = Some(tx);
    shared.write_held().unwrap();
    assert!(lock_builtin(&log.ending).is_none(), "dropped as its record was appended");
    assert_eq!(logged(&log.records).len(), 1, "taken before it was dropped: written");
    assert_eq!(shared.oldest_logged(), None, "over: no first is noted for it");
}

/// A table that records the undoing of the transactions that joined it,
/// each deletion asked and how each ended, and that refuses their
/// rollbacks, panics at them, or refuses to delete one row, if told to.
#[derive(Default)]
struct Ends {
    calls: Mutex<Vec<&'static str>>,
    refuses: bool,
    panics: bool,
    keeps: Option<crate::storage::RowId>,
}

impl crate::storage::TableStorage for Ends {
    fn insert(&self, _tx: TxId, _row: crate::storage::Row) -> Result<crate::storage::RowId> {
        Ok(0)
    }
    fn update(&self, _tx: TxId, _id: crate::storage::RowId, _row: crate::storage::Row) -> Result<()> {
        Ok(())
    }
    fn delete(&self, _tx: TxId, id: crate::storage::RowId) -> Result<()> {
        lock_builtin(&self.calls).push("delete");
        if self.keeps == Some(id) { Err(SqlError::new(Code::Io, "kept")) } else { Ok(()) }
    }
    fn restore(&self, _tx: TxId, _id: crate::storage::RowId, _row: crate::storage::Row) -> Result<()> {
        Ok(())
    }
    fn get(&self, _tx: TxId, _id: crate::storage::RowId) -> Result<Option<crate::storage::Row>> {
        Ok(None)
    }
    fn scan(self: Arc<Self>, _tx: TxId, _columns: &[usize]) -> crate::storage::Rows {
        Box::new(std::iter::empty())
    }
    fn row_count(&self) -> usize {
        0
    }
    fn commit(&self, _tx: TxId, _at: Timestamp) {
        lock_builtin(&self.calls).push("commit");
    }
    fn rollback(&self, _tx: TxId) -> Result<()> {
        lock_builtin(&self.calls).push("rollback");
        if self.panics {
            std::panic::resume_unwind(Box::new("the engine's rollback panics"));
        }
        if self.refuses { Err(SqlError::new(Code::Io, "refused")) } else { Ok(()) }
    }
}

/// A state logging to a memory log, and a transaction of it that joined
/// `table` and holds a table's lock and one record, written to the log if
/// `written`. It returns the state, the log, the lock and the transaction.
fn joined(table: &Arc<Ends>, written: bool) -> (State, Arc<dyn Log>, Arc<TableLock>, Txn) {
    let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
    let log: Arc<dyn Log> = Arc::new(crate::log::MemoryLog::default());
    st.log = Some(Arc::clone(&log));
    let tx = st.begin();
    let name = Arc::new(QualifiedName { auth: "A".into(), ident: "T".into() });
    let lock = Arc::new(TableLock::default());
    let storage: Arc<dyn crate::storage::TableStorage> = Arc::<Ends>::clone(table);
    {
        let mut state = lock_builtin(&tx.state);
        state.joined.push(Joined { table: name, storage });
        state.held.push(Arc::clone(&lock));
    }
    tx.log_change(deletion(1)).unwrap();
    if written {
        st.tx.write_held().unwrap();
    }
    (st, log, lock, tx)
}

/// Verifies: [X3.135-1986 §8.9]; [DESIGN] RULES.md D25, D1259, a
/// transaction dropped still open, neither committed nor rolled back, as
/// a function that began one of its own leaves it on an early error. The
/// drop rolls it back and tells each engine it joined. Its abort record
/// follows the record a checkpoint wrote of it, nothing is left holding
/// the log, the database still takes changes and its table is not
/// damaged. One that only read is ended in its engine too, with no record.
/// One ended already, rolled back, is not ended again by its drop.
/// Regression test (R-TEST-7). The drop released its locks and nothing
/// more, so its versions stayed in the engine with no end, and the engine
/// was never told.
#[test]
fn a_transaction_dropped_open_is_rolled_back() {
    let table = Arc::new(Ends::default());
    let (st, log, lock, tx) = joined(&table, true);
    let id = tx.id;
    drop(tx);
    assert_eq!(*lock_builtin(&table.calls), ["rollback"]);
    assert_eq!(logged(&*log), [(id, false), (id, true)], "its abort record after its record");
    assert_eq!(st.tx.oldest_logged(), None);
    assert!(st.tx.taking_changes().is_ok() && lock.damage().is_none());
    let reader = st.begin();
    let name = Arc::new(QualifiedName { auth: "A".into(), ident: "T".into() });
    let storage: Arc<dyn crate::storage::TableStorage> = Arc::<Ends>::clone(&table);
    lock_builtin(&reader.state).joined.push(Joined { table: name, storage });
    drop(reader);
    assert_eq!(*lock_builtin(&table.calls), ["rollback", "rollback"], "one that only read");
    assert_eq!(logged(&*log).len(), 2, "which logs nothing");
    let (again, _, _, ended) = joined(&table, false);
    again.rollback(&ended).unwrap();
    drop(ended);
    assert_eq!(lock_builtin(&table.calls).len(), 3, "ended once");
    assert_eq!(again.tx.active(), 0);
}

/// Drops, as `dropped` drops it, a transaction that joined `table`, and
/// asserts that its database then takes no change, naming the
/// transaction dropped (SQLCODE -915), and that the table it holds is
/// marked damaged. What the next change is refused with.
fn stops(table: &Arc<Ends>, dropped: impl FnOnce(Txn)) -> SqlError {
    let (st, _, lock, tx) = joined(table, false);
    dropped(tx);
    let refused = st.tx.taking_changes().unwrap_err();
    assert!(refused.code == Code::Io && refused.msg.contains("dropped before its end"), "{refused}");
    assert!(lock.damage().is_some());
    refused
}

/// Verifies: [DESIGN] RULES.md D19, D1258, D1259, a transaction dropped
/// still open that cannot be rolled back. Its engine refuses the rollback,
/// its state's lock is poisoned by a panic, it is dropped while a panic
/// unwinds, or its commit is under way with its participants taken and its
/// undo entries not. The database stops taking changes (SQLCODE -915,
/// naming the transaction dropped), and the table it holds is marked
/// damaged. Where the rollback could not be trusted the engine is asked
/// nothing.
#[test]
fn a_transaction_that_cannot_be_ended_stops_the_database() {
    stops(&Arc::new(Ends { refuses: true, ..Ends::default() }), drop);
    let table = Arc::new(Ends::default());
    stops(&table, |tx| {
        let poisoning = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _state = tx.state.lock();
            panic!("a panic holding the transaction's state");
        }));
        assert!(poisoning.is_err() && tx.state.is_poisoned());
    });
    stops(&table, |tx| {
        let unwinding = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _dropped_unwinding = tx;
            panic!("a panic with the transaction open");
        }));
        assert!(unwinding.is_err());
    });
    stops(&table, |tx| {
        let mut state = lock_builtin(&tx.state);
        let taken = std::mem::take(&mut state.joined);
        let first = taken.first().unwrap();
        let (name, storage) = (QualifiedName::clone(&first.table), Arc::clone(&first.storage));
        state.undo.push(UndoEntry::Inserted { table: name, storage, id: 1 }).unwrap();
    });
    assert!(lock_builtin(&table.calls).is_empty(), "no engine asked where the rollback could not be trusted");
}

/// Verifies: [DESIGN] RULES.md D19, D1259, a transaction dropped still
/// open whose rollback fails within the drop. In one case an engine refuses
/// to undo one of its three changes, and the others are undone all the
/// same and the engine told its end. In the other an engine's rollback
/// panics and the drop catches the panic. The database stops taking
/// changes (SQLCODE -915, naming the transaction dropped, and the panic)
/// and the table it holds is marked damaged. So no checkpoint follows a
/// transaction half ended.
#[test]
fn a_rollback_failing_in_a_drop_stops_the_database() {
    let keeping = Arc::new(Ends { keeps: Some(2), ..Ends::default() });
    stops(&keeping, |tx| {
        let mut state = lock_builtin(&tx.state);
        let first = state.joined.first().unwrap();
        let (name, storage) = (QualifiedName::clone(&first.table), Arc::clone(&first.storage));
        for id in 1_u64..=3_u64 {
            state.undo.push(UndoEntry::Inserted { table: name.clone(), storage: Arc::clone(&storage), id }).unwrap();
        }
    });
    assert_eq!(*lock_builtin(&keeping.calls), ["delete", "delete", "delete", "rollback"], "the rest undone, the engine told");
    let panicking = Arc::new(Ends { panics: true, ..Ends::default() });
    let refused = stops(&panicking, drop);
    assert!(refused.msg.contains("its rollback panicked"), "{refused}");
    assert_eq!(*lock_builtin(&panicking.calls), ["rollback"]);
}

/// Verifies: [DESIGN] RULES.md D29. Maintenance is due from a table's note,
/// looked at without a lock, until the tables noted are taken, each once.
#[test]
fn maintenance_is_due_from_a_note_until_taken() {
    let shared = Transactions::default();
    assert!(!shared.maintenance_due(), "none noted");
    let table = QualifiedName { auth: "A".into(), ident: "T".into() };
    shared.note_maintenance(&table);
    shared.note_maintenance(&table);
    assert!(shared.maintenance_due());
    assert_eq!(shared.take_maintenance().len(), 1);
    assert!(!shared.maintenance_due(), "taken");
}

/// Verifies: [DESIGN] RULES.md D2810. The job is asked for once a table
/// is noted, then not again until it takes the tables noted, and not while
/// it looks again itself.
#[test]
fn maintenance_is_asked_for_once_a_round() {
    let shared = Transactions::default();
    assert!(!shared.ask_maintenance(), "none noted");
    let table = QualifiedName { auth: "A".into(), ident: "T".into() };
    shared.note_maintenance(&table);
    assert!(shared.ask_maintenance(), "noted");
    shared.note_maintenance(&table);
    assert!(!shared.ask_maintenance(), "asked already");
    assert_eq!(shared.take_maintenance().len(), 1);
    shared.note_maintenance(&table);
    assert!(shared.ask_maintenance(), "noted after the take");
    shared.take_maintenance();
    shared.note_maintenance(&table);
    shared.maintenance_looks_again();
    assert!(!shared.ask_maintenance(), "the job looks again itself");
    shared.take_maintenance();
    shared.note_maintenance(&table);
    assert!(shared.ask_maintenance(), "taken again");
}

/// Verifies: [DESIGN] RULES.md D441, R-ERR-2, R-TEST-7. A sync of the log
/// that fails stops the database's changes. The failure kept says that the
/// database takes no change until it is opened again, and gives the log's
/// own error. Regression test. The failure kept said neither, and its
/// message began with no rule.
#[test]
fn a_failed_sync_is_kept_saying_what_it_stopped() {
    let shared = Arc::new(Transactions::default());
    let log = crate::log::MemoryLog::default();
    let failed = shared.sync(&log, Lsn(5)).unwrap_err();
    assert!(failed.msg.contains("no position 5"), "{}", failed.msg);
    let kept = shared.stopped_by().unwrap();
    assert!(kept.msg.starts_with("a sync of the log failed, so the database takes no change until it is opened again"), "{}", kept.msg);
    assert!(kept.msg.contains("no position 5"), "{}", kept.msg);
    assert!(shared.taking_changes().is_err(), "stopped");
}

/// A log, in memory, whose syncs are refused as a connection lost, as a
/// group's log refuses one once its replica stopped serving.
#[derive(Default)]
struct Lost(crate::log::MemoryLog);

impl Log for Lost {
    fn capabilities(&self) -> crate::log::LogCapabilities {
        self.0.capabilities()
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        self.0.append(record)
    }
    fn sync(&self, _through: Lsn) -> Result<()> {
        Err(SqlError::new(Code::Connection, "[TOOL] the replica stopped serving").with_state(SqlState::CONNECTION_FAILURE))
    }
    fn read_from(&self, from: Lsn) -> crate::log::Records<'_> {
        self.0.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.0.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.0.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.0.bytes_between(from, to)
    }
}

/// Verifies: [DESIGN] RULES.md D1618, D1413. A sync its log refuses as a
/// connection lost stops the database's changes, and each change after
/// is refused as that connection lost (SQLCODE -919, SQLSTATE 08006), so
/// its client connects again. A sync that fails otherwise is refused as
/// an I/O error (SQLCODE -915). Regression test (R-TEST-7). Every change
/// after was refused as an I/O error, which no client connects again
/// after.
#[test]
fn a_change_after_a_sync_refused_as_a_connection_lost_is_refused_so() {
    let shared = Arc::new(Transactions::default());
    let log = Lost::default();
    let at = log.append(b"r").unwrap();
    assert_eq!(shared.sync(&log, at).unwrap_err().sqlstate(), SqlState::CONNECTION_FAILURE);
    let refused = shared.taking_changes().unwrap_err();
    assert_eq!((refused.code, refused.sqlstate()), (Code::Connection, SqlState::CONNECTION_FAILURE), "{refused}");
    let failed = Arc::new(Transactions::default());
    assert!(failed.sync(&crate::log::MemoryLog::default(), Lsn(5)).is_err());
    assert_eq!(failed.taking_changes().unwrap_err().code, Code::Io);
}
