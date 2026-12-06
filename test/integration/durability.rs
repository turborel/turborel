//! Commit through the log (RULES.md D25). A transaction's row changes are
//! logged as made, and it commits when its commit record is durable. A
//! rollback, a failed statement and changes of definitions are logged too.
//! The tests cover what a failing log does to each, and the engines'
//! persistence, that is whose changes are logged and what `Strict` refuses.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use turborel::catalog::TableDesc;
use turborel::db::Database;
use turborel::error::{Code, Result};
use turborel::log::record::Change;
use turborel::log::{FileLogOptions, Log, Lsn, MemoryLog};
use turborel::storage::{Row, RowId, Rows, StorageEngine, TableStorage};
use turborel::txn::{Persistence, Policy, TxCapabilities, TxId};
use turborel::value::Value;

use crate::common::Watched;
use crate::common::{MemoryTable, count, files, setup};
use crate::logs::{self, BuiltIn, kinds, records};

/// The database of `setup`, logging to a fresh watched memory log.
fn logged() -> (Database, Arc<Watched>) {
    logs::logged(Arc::new(MemoryLog::new()))
}

/// Verifies: [X3.135-1986 §8.2 GR3]; [DESIGN] RULES.md D25. A transaction's
/// inserts, updates and deletes are logged as they are made, with their
/// row ids and images, then its commit record with its commit timestamp,
/// all under its transaction id; COMMIT returns once the commit record is
/// synced.
#[test]
fn a_commit_is_its_record_made_durable() {
    logs::a_commit_is_its_record_made_durable(Arc::new(MemoryLog::new()));
}

/// Verifies: [DESIGN] RULES.md D25, D36. A session whose LOG.COMMIT_SYNC
/// is OFF commits once its commit record is written, unsynced, its rows
/// seen by others at once; the next commit of a session of ON syncs
/// through its own record, and so the first's; the database's value is
/// every session's that sets none; a value not ON or OFF is refused. The
/// log's own sync job (LOG.SYNC_AFTER_MS) is left to the program here.
#[test]
fn a_commit_need_not_wait_for_the_log() {
    logs::a_commit_need_not_wait_for_the_log(Arc::new(MemoryLog::new()));
}

/// Verifies: [X3.135-1986 §8.9]; [DESIGN] RULES.md D25. A rolled-back
/// transaction logs its changes, then an abort record, and syncs nothing; a
/// transaction that changed nothing logs nothing, and its commit syncs
/// nothing.
#[test]
fn rollbacks_and_reads_are_logged_as_needed() {
    logs::rollbacks_and_reads_are_logged_as_needed(Arc::new(MemoryLog::new()));
}

/// Verifies: [X3.135-1986 §7.3 GR3b i]; [DESIGN] RULES.md D25. A statement
/// that fails after changing rows is undone, and logged as undone from its
/// first change, so recovery does not replay what it canceled; the
/// transaction goes on and commits.
#[test]
fn a_failed_statement_is_logged_undone() {
    logs::a_failed_statement_is_logged_undone(Arc::new(MemoryLog::new()));
}

/// Verifies: [DESIGN] RULES.md D25, D470, D1258, a failing log. A change
/// is held, not written, so it is made though the log fails. A commit
/// whose records and commit record cannot be written rolls the
/// transaction back (SQLCODE -913). Its abort record is refused too, so
/// the database takes no change from then on (SQLCODE -915), though the
/// log takes records again. Reads go on. A transaction whose held records
/// a checkpoint could not write can only roll back. Its COMMIT rolls it
/// back, its abort record is written once the log takes records again,
/// and the database goes on.
#[test]
fn changes_that_cannot_be_logged_do_not_commit() {
    let (stopped, refusing) = logged();
    let s = stopped.session("APP");
    refusing.fail_appends.store(true, Ordering::SeqCst);
    s.run("INSERT INTO T (ID) VALUES (9)").unwrap();
    assert_eq!(s.commit().err().map(|e| e.code), Some(Code::CommitFailed), "no commit record");
    refusing.fail_appends.store(false, Ordering::SeqCst);
    assert_eq!(count(&s, "SELECT ID FROM T"), 3, "the insert was rolled back");
    assert_eq!(s.run("INSERT INTO T (ID) VALUES (10)").err().map(|e| e.code), Some(Code::Io), "no abort record, so no change after");
    assert_eq!(count(&stopped.session("APP"), "SELECT ID FROM T"), 3, "reads go on");
    let (db, log) = logged();
    let t = db.session("APP");
    t.run("INSERT INTO T (ID) VALUES (10)").unwrap();
    log.fail_appends.store(true, Ordering::SeqCst);
    assert_eq!(db.write_held().err().map(|e| e.code), Some(Code::Io));
    log.fail_appends.store(false, Ordering::SeqCst);
    assert_eq!(t.commit().err().map(|e| e.code), Some(Code::CommitFailed), "its records part logged");
    assert_eq!(count(&db.session("APP"), "SELECT ID FROM T"), 3, "rolled back: no row 10");
    t.run("INSERT INTO T (ID) VALUES (12)").unwrap();
    t.commit().unwrap();
    assert_eq!(count(&db.session("APP"), "SELECT ID FROM T WHERE ID = 12"), 1, "the log takes records again");
}

/// Verifies: [DESIGN] RULES.md D25, a failing log. When the commit record is
/// written but cannot be synced, COMMIT reports the transaction in doubt
/// (SQLCODE -922, SQLSTATE 08007, transaction resolution unknown [ISO/IEC
/// 9075:1992 §4.29, §22.1]). No session sees its changes, its own neither.
/// It stays open, held until the database is dropped. From then on the
/// database takes no change, though its log syncs again, as a later sync
/// may succeed without what the failed one lost. A row change, the commit
/// of a transaction that wrote and a definition are each refused with
/// SQLCODE -915 naming the failure. Reads, rollbacks and commits of
/// transactions that wrote nothing go on. A transaction holding its
/// records has its commit refused, none of them written. Regression test
/// (R-TEST-7). The transaction was stamped committed, and other sessions
/// saw what recovery could lose.
#[test]
fn a_failed_sync_stops_the_database_taking_changes() {
    let (db, log) = logged();
    let s = db.session("APP");
    assert!(db.log_failure().is_none());
    s.run("INSERT INTO T (ID) VALUES (10)").unwrap();
    // A transaction holding its records as the database stops (RULES.md D470).
    let holding = db.session("APP");
    holding.run("INSERT INTO T (ID) VALUES (12)").unwrap();
    log.fail_syncs.store(true, Ordering::SeqCst);
    let error = s.commit().unwrap_err();
    assert_eq!((error.code, error.sqlcode(), error.sqlstate().as_str()), (Code::InDoubt, -922, "08007"));
    assert!(error.msg.contains("opened again"), "{error}");
    assert_eq!(count(&db.session("APP"), "SELECT ID FROM T WHERE ID = 10"), 0, "another session");
    assert_eq!(count(&s, "SELECT ID FROM T WHERE ID = 10"), 0, "its own session, in a new transaction");
    assert_eq!(db.active_transactions().unwrap(), 3, "held in doubt, beside the reading one and the holding one");
    assert_eq!(kinds(&*log).last().map(String::as_str), Some("Commit"));
    log.fail_syncs.store(false, Ordering::SeqCst);
    let cause = db.log_failure().expect("the failure kept");
    assert_eq!(cause.code, Code::Io);
    let refused = s.run("INSERT INTO T (ID) VALUES (11)").unwrap_err();
    assert_eq!(refused.code, Code::Io);
    assert!(refused.msg.contains("opened again"), "{refused}");
    s.rollback().unwrap();
    assert_eq!(count(&s, "SELECT ID FROM T"), 3, "reads go on");
    s.commit().unwrap();
    assert_eq!(db.schema("CREATE SCHEMA AUTHORIZATION B CREATE TABLE S (K INTEGER)").err().map(|e| e.code), Some(Code::Io));
    assert!(holding.commit().is_err(), "its commit refused, its records not written first");
    assert_eq!(kinds(&*log).last().map(String::as_str), Some("Commit"), "nothing logged since, no abort among it");
}

/// Verifies: [DESIGN] RULES.md D25, a commit in doubt, over the operating
/// system's files. A commit whose log sync fails is reported in doubt
/// (SQLCODE -922, SQLSTATE 08007), and told as a `Failed` event of level
/// error. Another session does not see its rows, and no writer is taken
/// (-915). The database is closed as a crash leaves it, not cleanly, its
/// lock given up (RULES.md D3823). Opened again, it is recovered from what
/// the log holds. It is committed
/// if its commit record reached the disk, its rows there. It is rolled
/// back if not, its rows gone, the record cut off as a write lost with the
/// failed sync.
/// Regression test (R-TEST-7). A commit whose sync failed was stamped
/// committed, its rows seen by other sessions though recovery could lose
/// them.
#[test]
fn a_commit_whose_sync_fails_is_in_doubt_until_recovered() {
    use turborel::db::{OpenOptions, Opened};

    use crate::faults::{FaultyFs, Op, Rule};
    use crate::log_sync::last_segment;

    for reached in [true, false] {
        // A write reaches a store only by its sync, so there no commit
        // record reaches it whose sync failed (RULES.md D1544).
        if reached && crate::database::test_store().is_some() {
            continue;
        }
        let scratch = crate::common::Scratch::new(&format!("durability-in-doubt-{reached}"));
        let dir = scratch.path("db");
        let (fs, faults) = FaultyFs::with_faults();
        let db = Database::new();
        let kept = crate::common::Kept::default();
        db.set_diagnostics(Box::new(kept.clone())).unwrap();
        db.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
        let (s, other) = (db.session("A"), db.session("A"));
        s.run("INSERT INTO T VALUES (1)").unwrap();
        s.commit().unwrap();
        s.run("INSERT INTO T VALUES (2)").unwrap();
        s.run("INSERT INTO T VALUES (3)").unwrap();
        let segment = last_segment(&dir);
        faults.inject(Rule::fail(Op::Sync).on("/log/"));
        let error = s.commit().unwrap_err();
        faults.clear();
        assert_eq!((error.code, error.sqlstate().as_str()), (Code::InDoubt, "08007"), "{error}");
        let told = kept.taken();
        assert!(
            told.iter().any(|(level, e)| *level == turborel::diagnostics::Level::Error && e.contains("Failed") && e.contains("InDoubt")),
            "told as an error: {told:?}"
        );
        assert_eq!(count(&other, "SELECT K FROM T"), 1, "not seen by another session");
        assert_eq!(other.run("INSERT INTO T VALUES (4)").err().map(|e| e.code), Some(Code::Io), "no writer");
        other.rollback().unwrap();
        db.close().unwrap();
        let closed = kept.events().into_iter().any(|e| matches!(e, turborel::diagnostics::Event::Closed));
        assert!(!closed, "closed as a crash leaves it, not cleanly");
        drop((s, other, db));
        if !reached {
            faults.cut_to_synced(&segment);
        }
        let again = Database::new();
        let opened = again.open_files(&files(), &dir, &OpenOptions::default()).unwrap();
        assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
        let expected = if reached { 3 } else { 1 };
        assert_eq!(count(&again.session("A"), "SELECT K FROM T"), expected, "reached the disk: {reached}");
        again.session("A").run("INSERT INTO T VALUES (5)").unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D25. A transaction that wrote before the
/// log's sync failed cannot commit after it. It is rolled back (SQLCODE
/// -913), naming the failure.
#[test]
fn a_writer_open_when_the_log_fails_rolls_back() {
    let (db, log) = logged();
    let (writer, other) = (db.session("APP"), db.session("APP"));
    writer.run("INSERT INTO T (ID) VALUES (20)").unwrap();
    other.run("INSERT INTO T (ID) VALUES (21)").unwrap();
    log.fail_syncs.store(true, Ordering::SeqCst);
    assert_eq!(other.commit().err().map(|e| e.code), Some(Code::InDoubt));
    log.fail_syncs.store(false, Ordering::SeqCst);
    let refused = writer.commit().unwrap_err();
    assert_eq!(refused.code, Code::CommitFailed);
    assert!(refused.msg.contains("sync of the log failed"), "{refused}");
    assert_eq!(count(&db.session("APP"), "SELECT ID FROM T WHERE ID = 20"), 0);
}

/// Verifies: [X3.135-1986 §6.1]; [DESIGN] RULES.md D25. A `<schema>` and an
/// index are logged, and synced, before they are published; if the log
/// cannot take them, they are refused and the definitions stay as they were.
#[test]
fn definitions_are_logged_before_they_are_published() {
    logs::definitions_are_logged_before_they_are_published(Arc::new(MemoryLog::new()));
}

/// Verifies: [DESIGN] RULES.md D25. By default a database logs nothing; a
/// log set later is used by transactions begun from then on, while one
/// already open keeps the log it began with.
#[test]
fn the_log_is_chosen_when_a_transaction_begins() {
    let db = setup();
    let early = db.session("APP");
    early.run("INSERT INTO T (ID) VALUES (10)").unwrap();
    let log = Arc::new(Watched::default());
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    early.commit().unwrap();
    assert!(records(&*log).is_empty(), "begun before the log was set");
    let later = db.session("APP");
    later.run("INSERT INTO T (ID) VALUES (11)").unwrap();
    later.commit().unwrap();
    assert_eq!(kinds(&*log), ["Insert", "Commit"]);
}

/// Verifies: [DESIGN] RULES.md D25. With a file log, a committed
/// transaction's records are in the log's files once COMMIT returns. A log
/// opened anew from them holds its changes and its commit.
#[test]
fn a_file_log_holds_what_was_committed() {
    let scratch = crate::common::Scratch::new("durability-file");
    logs::a_log_holds_what_was_committed(&BuiltIn(FileLogOptions::default()), &scratch.path("log"));
}

/// An engine that declares the persistence it is made with, its rows a
/// `MemoryTable`'s.
struct Declared(Persistence);

struct DeclaredTable {
    rows: MemoryTable,
    persistence: Persistence,
}

impl StorageEngine for Declared {
    fn name(&self) -> &'static str {
        match self.0 {
            Persistence::Logged => "logged",
            Persistence::Forced => "forced",
            Persistence::External => "external",
            Persistence::None => "scratch",
        }
    }
    fn create_table(&self, _: &TableDesc) -> Result<Box<dyn TableStorage>> {
        Ok(Box::new(DeclaredTable { rows: MemoryTable::new(), persistence: self.0 }))
    }
}

impl TableStorage for DeclaredTable {
    fn insert(&self, tx: TxId, row: Row) -> Result<RowId> {
        self.rows.insert(tx, row)
    }
    fn update(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.rows.update(tx, id, row)
    }
    fn delete(&self, tx: TxId, id: RowId) -> Result<()> {
        self.rows.delete(tx, id)
    }
    fn restore(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.rows.restore(tx, id, row)
    }
    fn get(&self, tx: TxId, id: RowId) -> Result<Option<Row>> {
        self.rows.get(tx, id)
    }
    fn scan(self: Arc<Self>, _: TxId, _: &[usize]) -> Rows {
        self.rows.live_rows()
    }
    fn row_count(&self) -> usize {
        self.rows.row_count()
    }
    fn capabilities(&self) -> TxCapabilities {
        TxCapabilities { persistence: self.persistence, ..TxCapabilities::default() }
    }
}

/// A database with schema P holding table L, F, E and N in engines that
/// declare `Logged`, `Forced`, `External` and `None`, under `policy`, with
/// a log whose durability is `durable`; and the log.
fn declared(policy: Policy, durable: bool) -> (Database, Arc<Watched>) {
    let db = Database::new();
    declare_in(&db, policy);
    let log = Arc::new(Watched { durable, ..Watched::default() });
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    (db, log)
}

/// `db` given schema P holding table L, F, E and N in engines that declare
/// `Logged`, `Forced`, `External` and `None`, under `policy`.
pub(crate) fn declare_in(db: &Database, policy: Policy) {
    for (persistence, table) in
        [(Persistence::Logged, "L"), (Persistence::Forced, "F"), (Persistence::External, "E"), (Persistence::None, "N")]
    {
        let engine = Declared(persistence);
        let name = engine.name();
        db.register_engine(Box::new(engine)).unwrap();
        db.place_table(&format!("P.{table}"), name).unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION P CREATE TABLE L (K INTEGER) CREATE TABLE F (K INTEGER) CREATE TABLE E (K INTEGER) CREATE TABLE N (K INTEGER)")
        .unwrap();
    db.set_transaction_policy(policy).unwrap();
}

/// The code of inserting into `table` in a transaction of its own, which
/// is then rolled back.
pub(crate) fn insert_alone(db: &Database, table: &str) -> Option<Code> {
    let s = db.session("P");
    let code = s.run(&format!("INSERT INTO {table} VALUES (1)")).err().map(|e| e.code);
    s.rollback().unwrap();
    code
}

/// Verifies: [X3.135-1986 §4.16]; [DESIGN] RULES.md D25, persistence under
/// `Strict`. A `Forced` engine is written only with a durable log, a `None`
/// engine only without one, and a `Logged` one always. `Permissive` allows
/// them all.
///
/// MC/DC of the two refusals (persistence, log durable) follows. `Forced`
/// is tried with and without a durable log, against `Logged` without one.
/// `None` is tried with and without one, against `Logged` with one.
#[test]
fn strict_refuses_persistence_the_log_cannot_back() {
    let (durable, _) = declared(Policy::Strict, true);
    let (volatile, _) = declared(Policy::Strict, false);
    assert_eq!((insert_alone(&durable, "F"), insert_alone(&volatile, "F")), (None, Some(Code::Policy)));
    assert_eq!((insert_alone(&durable, "N"), insert_alone(&volatile, "N")), (Some(Code::Policy), None));
    assert_eq!((insert_alone(&durable, "L"), insert_alone(&volatile, "L")), (None, None));
    let (permissive, _) = declared(Policy::Permissive, false);
    assert_eq!(insert_alone(&permissive, "F"), None);
}

/// Verifies: [X3.135-1986 §4.16]; [DESIGN] RULES.md D25, persistence under
/// `Strict`. A transaction that writes an `External` engine's table writes
/// no other, in either order; a refused write leaves the transaction as it
/// was, so it can go on writing the kind it began with.
#[test]
fn an_external_engine_is_written_alone() {
    let (db, _) = declared(Policy::Strict, true);
    let s = db.session("P");
    s.run("INSERT INTO E VALUES (1)").unwrap();
    assert_eq!(s.run("INSERT INTO L VALUES (1)").err().map(|e| e.code), Some(Code::Policy));
    s.run("INSERT INTO E VALUES (2)").unwrap();
    s.commit().unwrap();
    s.run("INSERT INTO L VALUES (1)").unwrap();
    assert_eq!(s.run("INSERT INTO E VALUES (3)").err().map(|e| e.code), Some(Code::Policy));
    s.run("INSERT INTO F VALUES (1)").unwrap();
    s.commit().unwrap();
    let (permissive, _) = declared(Policy::Permissive, true);
    let p = permissive.session("P");
    p.run("INSERT INTO E VALUES (1)").unwrap();
    p.run("INSERT INTO L VALUES (1)").unwrap();
}

/// Verifies: [DESIGN] RULES.md D25. The changes of tables the database
/// recovers (`Logged`, `Forced`) are logged; those of `External` and
/// `None` engines are not, as they are never redone or undone from the log.
#[test]
fn only_recovered_engines_are_logged() {
    let (db, log) = declared(Policy::Permissive, true);
    let s = db.session("P");
    for table in ["L", "F", "E", "N"] {
        s.run(&format!("INSERT INTO {table} VALUES (1)")).unwrap();
    }
    s.commit().unwrap();
    let tables: Vec<String> = records(&*log)
        .into_iter()
        .filter_map(|(_, r)| if let Change::Insert { table, .. } = r.change { Some(table.ident) } else { None })
        .collect();
    assert_eq!(tables, ["L", "F"]);
}

/// Verifies: [DESIGN] RULES.md D25. `TableStorage::apply`, by which
/// recovery redoes and undoes, puts or removes a row by id whatever it
/// holds, and applying a change twice is as applying it once; an engine
/// keeping nothing is durable through position 0.
#[test]
fn applying_a_change_twice_is_applying_it_once() {
    let table = MemoryTable::new();
    let row = || vec![Value::Char("v".into())];
    for _ in 0..2 {
        table.apply(5, Some(row())).unwrap();
    }
    assert_eq!((table.row_count(), table.get(0, 5).unwrap().map(|r| r[0].to_string())), (1, Some("v".to_owned())));
    table.apply(5, Some(vec![Value::Char("w".into())])).unwrap();
    assert_eq!(table.get(0, 5).unwrap().map(|r| r[0].to_string()), Some("w".to_owned()));
    for _ in 0..2 {
        table.apply(5, None).unwrap();
    }
    assert_eq!((table.row_count(), table.get(0, 5).unwrap().is_none()), (0, true));
    assert_eq!(table.durable_through(), Lsn(0));
}
