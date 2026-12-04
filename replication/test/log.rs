//! The replicated log of one replica (RULES.md D25, D57). The suites every
//! log passes, of `turborel-test-support`, run on it as the core runs them
//! on its built-in logs. They run over a journal in memory and over the
//! core's file log. Then come the tests of what is its own. They cover its
//! journal's entries, a replica made again from its journal, and what it
//! refuses.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use turborel::bytes::Put;
use turborel::error::Code;
use turborel::log::{FileLog, FileLogOptions, Log, Lsn, MemoryLog};
use turborel_replication::{
    ALONE, Consensus, Input, Journal, LogJournal, MakeAlone, Mark, Member, Output, Recovered, ReplicaEvent, ReplicaId, ReplicatedLog,
    ReplicatedLogs, Role, STORAGE_NAME, Vr, vr_alone,
};
use turborel_test_support::Scratch;
use turborel_test_support::database::{crc32c, os};
use turborel_test_support::logs::{self, LogKind, Watched, all, contract, record};

use turborel_test_support::replication::configuration;

use crate::common::options;

/// VR of the tests' options, alone.
fn make() -> MakeAlone {
    vr_alone(options())
}

/// A new replicated log whose journal is kept in `journal`.
fn over(journal: Arc<dyn Log>) -> Arc<ReplicatedLog> {
    Arc::new(ReplicatedLog::create(journal, &make()).unwrap())
}

/// A new replicated log, its journal in memory.
fn in_memory() -> Arc<ReplicatedLog> {
    over(Arc::new(MemoryLog::new()))
}

/// Replicated logs of one replica, their journals file logs.
struct Replicated;

impl LogKind for Replicated {
    fn create(&self, dir: &Path) -> Arc<dyn Log> {
        over(Arc::new(FileLog::create(os(), dir, crc32c(), FileLogOptions::default()).unwrap()))
    }
    fn open(&self, dir: &Path) -> Arc<dyn Log> {
        let (journal, _) = FileLog::open(os(), dir, &[crc32c()], &[], FileLogOptions::default()).unwrap();
        Arc::new(ReplicatedLog::open(Arc::new(journal), &make()).unwrap())
    }
    fn storage(&self) -> Option<Box<dyn turborel::db::LogStorage>> {
        Some(Box::new(ReplicatedLogs::vr(FileLogOptions::default(), options())))
    }
}

/// Verifies: [DESIGN] RULES.md D25, D57. The replicated log of one replica
/// keeps the `Log` contract, its journal in memory and in a file log. Its
/// positions, reading back, syncs and truncation are as the contract says.
/// It is as durable as its journal.
#[test]
fn the_replicated_log_keeps_the_contract() {
    let memory = in_memory();
    contract(&*memory);
    assert!(!memory.capabilities().durable);
    let scratch = Scratch::new("replicated-contract");
    let files = Replicated.create(&scratch.path("log"));
    contract(&*files);
    assert!(files.capabilities().durable);
}

/// Verifies: [DESIGN] RULES.md D25, D57. The replicated log. A
/// transaction's records appended, synced at the commit, and read back
/// after the log is opened again, decode to what was written, in order.
#[test]
fn records_go_through_the_replicated_log() {
    let scratch = Scratch::new("replicated-records");
    logs::records_go_through(&Replicated, &scratch.path("log"));
}

/// Verifies: [X3.135-1986 §8.2 GR3]; [DESIGN] RULES.md D25, D57. Over the
/// replicated log, a transaction's changes are logged as made, then its
/// commit record, synced. COMMIT SYNC OFF commits unsynced, a later sync
/// covering it. A rollback and a failed statement are logged as such. A
/// read logs nothing. Definitions are logged and synced before they are
/// published.
#[test]
fn the_database_writes_the_replicated_log_as_any() {
    logs::a_commit_is_its_record_made_durable(in_memory());
    logs::a_commit_need_not_wait_for_the_log(in_memory());
    logs::rollbacks_and_reads_are_logged_as_needed(in_memory());
    logs::a_failed_statement_is_logged_undone(in_memory());
    logs::definitions_are_logged_before_they_are_published(in_memory());
}

/// Verifies: [DESIGN] RULES.md D25, D57. With the replicated log, a
/// committed transaction's records are in its journal's files once COMMIT
/// returns. The log opened anew holds its changes and its commit.
#[test]
fn the_replicated_log_holds_what_was_committed() {
    let scratch = Scratch::new("replicated-holds");
    logs::a_log_holds_what_was_committed(&Replicated, &scratch.path("log"));
}

/// Verifies: [X3.135-1986 §4.16, §8.9]; [DESIGN] RULES.md D25, D57. A
/// database recovered from the replicated log after a crash holds what was
/// committed and only that, its definitions back. Recovered again from the
/// log grown since, it holds the new rows too.
#[test]
fn a_crashed_database_recovers_from_the_replicated_log() {
    let scratch = Scratch::new("replicated-recovery");
    logs::a_crashed_database_recovers_what_was_committed(&Replicated, &scratch.path("log"));
}

/// Verifies: [X3.135-1986 §4.16]; [DESIGN] RULES.md D25, D57. A database
/// kept in a directory, its log replicated (`ReplicatedLogs`), closed
/// cleanly, is reopened in place, its replica made again from its journal.
/// One stopped without closing is recovered from it.
#[test]
fn a_database_with_a_replicated_log_reopens_and_recovers() {
    let scratch = Scratch::new("replicated-reopen");
    logs::a_closed_database_reopens_in_place(&Replicated, &scratch.path("clean"));
    logs::a_database_not_closed_is_recovered(&Replicated, &scratch.path("crash"));
    assert_eq!(Replicated.storage().unwrap().name(), STORAGE_NAME);
}

/// An entry of tag `tag` as `LogJournal` writes it, at `at`, holding
/// `bytes`. Tag 1 is a record at a position, 2 a truncation and 3 a state.
fn entry(tag: u8, at: u64, bytes: &[u8]) -> Vec<u8> {
    let mut entry = vec![tag];
    if tag != 3 {
        entry.put_u64(at);
    }
    if tag == 1 {
        // Not marked.
        entry.push(0);
    }
    entry.extend_from_slice(bytes);
    entry
}

/// Verifies: [DESIGN] RULES.md D57. The journal kept in a log. Records
/// written at the position after the last, truncated, written again, and a
/// state, are what it holds once opened again; `sync` returns each record
/// made durable once, in order, those a state made durable too. An entry
/// of no tag known, cut short, at position 0, or writing past the
/// position after the last while records are held, is refused (SQLCODE
/// -916). A log whose first entry is a record at a later position begins
/// its window before it, as a log cut by retention does.
#[test]
fn the_journal_holds_what_its_writes_left() {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, recovered) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(recovered, Recovered::default());
    for n in 1..=3_u64 {
        journal.persist(Lsn(n), &record(usize::try_from(n).unwrap())).unwrap();
    }
    assert_eq!(journal.sync().unwrap(), [Lsn(1), Lsn(2), Lsn(3)]);
    assert_eq!(journal.sync().unwrap(), [], "each once");
    journal.truncate(Lsn(1)).unwrap();
    journal.persist(Lsn(2), b"again").unwrap();
    journal.persist_state(b"view").unwrap();
    assert_eq!(journal.sync().unwrap(), [Lsn(2)], "made durable by the state");
    let (_, reopened) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(
        reopened,
        Recovered {
            state: Some(b"view".to_vec()),
            first: Lsn(0),
            records: vec![record(1).into(), b"again".as_slice().into()],
            marks: std::collections::BTreeMap::new(),
            delivered: Lsn(0)
        }
    );
    for bad in [vec![9_u8], vec![1_u8, 1], entry(1, 0, b"none before 1"), entry(2, 1, b"more")] {
        let damaged: Arc<dyn Log> = Arc::new(MemoryLog::new());
        damaged.append(&bad).unwrap();
        assert_eq!(LogJournal::open(damaged).err().map(|e| e.code), Some(Code::Corrupt), "{bad:?}");
    }
    let gap: Arc<dyn Log> = Arc::new(MemoryLog::new());
    gap.append(&entry(1, 1, b"one")).unwrap();
    gap.append(&entry(1, 4, b"past")).unwrap();
    assert_eq!(LogJournal::open(gap).err().map(|e| e.code), Some(Code::Corrupt), "a record past the last held");
    let cut: Arc<dyn Log> = Arc::new(MemoryLog::new());
    cut.append(&entry(1, 4, b"past")).unwrap();
    let (_, window) = LogJournal::open(cut).unwrap();
    assert_eq!(
        window,
        Recovered {
            state: None,
            first: Lsn(3),
            records: vec![b"past".as_slice().into()],
            marks: std::collections::BTreeMap::new(),
            delivered: Lsn(0)
        },
        "a window begun by its first record"
    );
}

/// Verifies: [EXTENSION] RULES.md D57. The journal kept in a log. A mark
/// written before its record, for the position after the last, is the
/// record's once that is written next, and void if the journal ends after
/// it, or if any other entry follows it. A record written later at the
/// position is another's, unmarked. A mark for a record held marks it.
#[test]
fn a_mark_before_its_record_is_void_unless_the_record_follows() {
    let marked = |epoch: u64| Mark { epoch, configuration: vec![Member { id: ReplicaId(1), address: "a:1".into() }] };
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    journal.persist(Lsn(1), b"one").unwrap();
    journal.mark(Lsn(2), &marked(1)).unwrap();
    journal.sync().unwrap();
    let (_, pending) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert!(pending.marks.is_empty(), "void, the journal ending after it: {:?}", pending.marks);
    let (mut again, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    again.persist(Lsn(2), b"another").unwrap();
    again.sync().unwrap();
    let (_, unmarked) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(unmarked.records, [turborel_replication::Record::from(&b"one"[..]), turborel_replication::Record::from(&b"another"[..])]);
    assert!(unmarked.marks.is_empty(), "another's record: {:?}", unmarked.marks);
    let (mut third, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    third.mark(Lsn(3), &marked(2)).unwrap();
    third.persist(Lsn(3), b"three").unwrap();
    third.mark(Lsn(1), &marked(3)).unwrap();
    third.sync().unwrap();
    let (_, held) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(held.marks.get(&Lsn(3)), Some(&marked(2)), "the record's, written next");
    assert_eq!(held.marks.get(&Lsn(1)), Some(&marked(3)), "a record held");
    let (mut fourth, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    fourth.mark(Lsn(4), &marked(4)).unwrap();
    fourth.truncate(Lsn(2)).unwrap();
    fourth.persist(Lsn(3), b"three again").unwrap();
    fourth.persist(Lsn(4), b"four").unwrap();
    fourth.sync().unwrap();
    let (_, after) = LogJournal::open(log).unwrap();
    assert_eq!(
        after.marks.keys().copied().collect::<Vec<_>>(),
        [Lsn(1)],
        "the pending mark void after another entry, the one at 3 truncated"
    );
}

/// Verifies: [DESIGN] RULES.md D57 [VRR §4.3]. A replica alone is made
/// again from its journal, its view written as it first opened. It does
/// not serve again in the view it served in. It takes the next view at
/// once, there being no other replica to wait for, its records where they
/// were. Appends go on after them, committed as they are synced, and the
/// next view is written to its journal.
#[test]
fn a_replica_alone_rejoins_in_the_next_view() {
    let journal: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let log = over(Arc::clone(&journal));
    let first: Vec<Lsn> = (0..5).map(|n| log.append(&record(n)).unwrap()).collect();
    log.sync(first[4]).unwrap();
    drop(log);
    let (_, held) = LogJournal::open(Arc::clone(&journal)).unwrap();
    assert_eq!((held.state.is_some(), held.records.len()), (true, 5), "the view written as it opened");
    let again = ReplicatedLog::open(Arc::clone(&journal), &make()).unwrap();
    assert_eq!(all(&again, Lsn(0)), first.iter().copied().zip((0..5).map(record)).collect::<Vec<_>>());
    let next = again.append(b"after").unwrap();
    assert_eq!(next, Lsn(6));
    again.sync(next).unwrap();
    let (_, later) = LogJournal::open(journal).unwrap();
    assert!(later.state.is_some(), "the next view written");
    assert_eq!(later.records.len(), 6);
    assert_eq!(again.read_at(Lsn(0)).unwrap(), None);
    assert_eq!(again.read_at(next).unwrap(), Some(b"after".to_vec()));
}

/// Verifies: [DESIGN] RULES.md D57. Refusals of the replicated log. A new
/// replica's journal holding an entry (SQLCODE -910). A consensus that
/// does not serve alone, as a backup of a larger group (-910). A sync the
/// group has not committed, as one of a larger group appending with no
/// backup to hear it (-915).
#[test]
fn the_replicated_log_refuses_what_it_cannot_be() {
    let used: Arc<dyn Log> = Arc::new(MemoryLog::new());
    used.append(&entry(3, 0, b"view")).unwrap();
    assert_eq!(ReplicatedLog::create(used, &make()).err().map(|e| e.code), Some(Code::Api));
    let group = [ALONE, ReplicaId(2), ReplicaId(3)];
    let backup: MakeAlone = Arc::new(move |_| Ok(Box::new(Vr::new(&configuration(&group), ReplicaId(2), options())?)));
    assert_eq!(ReplicatedLog::create(Arc::new(MemoryLog::new()), &backup).err().map(|e| e.code), Some(Code::Api));
    let primary: MakeAlone = Arc::new(move |_| Ok(Box::new(Vr::new(&configuration(&group), ALONE, options())?)));
    let log = ReplicatedLog::create(Arc::new(MemoryLog::new()), &primary).unwrap();
    let at = log.append(b"unheard").unwrap();
    assert_eq!(log.sync(at).err().map(|e| e.code), Some(Code::Io));
    log.sync(Lsn(0)).unwrap();
}

/// Verifies: [DESIGN] RULES.md D57. A failing journal. An append it cannot
/// write fails (SQLCODE -915), and so does every call after that changes
/// the log, as the consensus counted on what the journal lost. A sync it
/// cannot make fails so too. What the log holds is still read.
#[test]
fn a_failing_journal_stops_the_replicated_log() {
    let appends = Arc::new(Watched::default());
    let inner: Arc<dyn Log> = appends.clone();
    let log = over(inner);
    let kept = log.append(b"kept").unwrap();
    appends.fail_appends.store(true, Ordering::SeqCst);
    assert_eq!(log.append(b"lost").err().map(|e| e.code), Some(Code::Io));
    appends.fail_appends.store(false, Ordering::SeqCst);
    assert_eq!(log.append(b"after").err().map(|e| e.code), Some(Code::Io), "stopped");
    assert_eq!(log.sync(kept).err().map(|e| e.code), Some(Code::Io));
    assert_eq!(log.read_at(kept).unwrap(), Some(b"kept".to_vec()));

    let syncs = Arc::new(Watched::default());
    let failing: Arc<dyn Log> = syncs.clone();
    let unsynced = over(failing);
    let at = unsynced.append(b"unsynced").unwrap();
    syncs.fail_syncs.store(true, Ordering::SeqCst);
    assert_eq!(unsynced.sync(at).err().map(|e| e.code), Some(Code::Io));
    syncs.fail_syncs.store(false, Ordering::SeqCst);
    assert_eq!(unsynced.sync(at).err().map(|e| e.code), Some(Code::Io), "stopped");
}

/// A consensus of the test's own. It serves at its first tick. It answers
/// an append with what `answer` gives, which may be any output the log
/// carries out alone.
struct Scripted {
    answer: fn(Vec<u8>) -> Vec<Output>,
}

impl Consensus for Scripted {
    fn name(&self) -> &'static str {
        "scripted"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        match input {
            Input::Tick => out.push(Output::Role(Role::Primary { view: 0 })),
            Input::Append(record) => out.extend((self.answer)(record.to_vec())),
            Input::Received { .. }
            | Input::LateTick
            | Input::Persisted(_)
            | Input::Applied(_)
            | Input::Installed { .. }
            | Input::Opened(_)
            | Input::Reconfigure { .. }
            | Input::Retain(_)
            | Input::HandOver(_) => {}
        }
    }
}

/// Verifies: [DESIGN] RULES.md D57. The replicated log carries out a
/// consensus's outputs as its contract says. An append refused, or given
/// no position, fails (SQLCODE -910). Frames, deliveries, outcomes, state
/// fetches, events to the operator and a change of role change nothing
/// the log holds.
#[test]
fn the_replicated_log_carries_out_what_its_consensus_says() {
    let made = |answer: fn(Vec<u8>) -> Vec<Output>| {
        let journal = LogJournal::open(Arc::new(MemoryLog::new())).unwrap().0;
        ReplicatedLog::alone(Box::new(Scripted { answer }), Box::new(journal), Vec::new()).unwrap()
    };
    let refused = made(|_| vec![Output::Assigned(Lsn(1)), Output::Event(ReplicaEvent::AppendRefused)]);
    assert_eq!(refused.append(b"r").err().map(|e| e.code), Some(Code::Api));
    let silent = made(|_| vec![]);
    assert_eq!(silent.append(b"s").err().map(|e| e.code), Some(Code::Api));
    let noisy = made(|record| {
        vec![
            Output::Send { to: ReplicaId(2), frame: record.clone().into() },
            Output::Deliver { through: Lsn(1) },
            Output::Outcome { at: Lsn(1), kept: Some(true) },
            Output::FetchState { from: ReplicaId(2) },
            Output::Event(ReplicaEvent::ViewChanged { view: 1, primary: ALONE }),
            Output::Event(ReplicaEvent::FrameRefused { from: ReplicaId(2), why: String::new() }),
            Output::Persist { at: Lsn(1), record: record.into() },
            Output::Assigned(Lsn(1)),
            Output::Role(Role::Backup),
        ]
    });
    assert_eq!(noisy.append(b"n").unwrap(), Lsn(1));
    assert_eq!(noisy.end(), Lsn(2));
    noisy.truncate_before(Lsn(2)).unwrap();
    assert_eq!(all(&noisy, Lsn(0)).len(), 1, "nothing removed: the consensus keeps its whole log");
    assert_eq!(Scripted { answer: |_| vec![] }.name(), "scripted");
}

/// Verifies: [EXTENSION] RULES.md D1413. The journal kept in a log. The
/// position its database was last given the records through
/// (`Journal::delivered`) is what it holds once opened again, the highest
/// written, no further than a truncation or the records it holds, and
/// none once retention begins the log again before it, the records after
/// a state transfer's. Written between a mark and its record, it leaves
/// the mark the record's. Regression test (R-TEST-7). A replica's
/// database, opened again, recovered from its checkpoint alone, though its
/// journal held records it had been given committed.
#[test]
fn the_journal_holds_where_its_database_was_given_the_log() {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    for n in 1..=4_u64 {
        journal.persist(Lsn(n), &record(usize::try_from(n).unwrap())).unwrap();
    }
    journal.delivered(Lsn(3)).unwrap();
    journal.delivered(Lsn(2)).unwrap();
    assert_eq!(LogJournal::open(Arc::clone(&log)).unwrap().1.delivered, Lsn(3), "the highest");
    journal.truncate(Lsn(2)).unwrap();
    assert_eq!(LogJournal::open(Arc::clone(&log)).unwrap().1.delivered, Lsn(2), "no further than a truncation");
    let mark = Mark { epoch: 1, configuration: vec![Member { id: ReplicaId(1), address: "a:1".into() }] };
    journal.mark(Lsn(3), &mark).unwrap();
    journal.delivered(Lsn(2)).unwrap();
    journal.persist(Lsn(3), &record(3)).unwrap();
    let (_, marked) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!((marked.delivered, marked.marks.get(&Lsn(3))), (Lsn(2), Some(&mark)), "the mark the record's");
    journal.retain(Lsn(1)).unwrap();
    assert_eq!(LogJournal::open(Arc::clone(&log)).unwrap().1.delivered, Lsn(2), "retained before it");
    journal.retain(Lsn(0)).unwrap();
    assert_eq!(LogJournal::open(Arc::clone(&log)).unwrap().1.delivered, Lsn(0), "begun again before it");

    let unheld: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut short, _) = LogJournal::open(Arc::clone(&unheld)).unwrap();
    short.persist(Lsn(1), &record(1)).unwrap();
    short.delivered(Lsn(5)).unwrap();
    assert_eq!(LogJournal::open(unheld).unwrap().1.delivered, Lsn(1), "no further than the records held");
}
