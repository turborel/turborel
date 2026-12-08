//! Log retention (RULES.md D57). A replica's log is a window. The records
//! its database holds in its files are let go, in VR, in the journal and
//! in the driver. A replica behind what another retains asks for a state
//! transfer, and installs one.

use std::sync::{Arc, Mutex};

use turborel::disk::io::Durability;
use turborel::log::{FileLog, FileLogOptions, Log, Lsn, MemoryLog};
use turborel_replication::driver::Unwatched;
use turborel_replication::vr::Status;
use turborel_replication::{Consensus, Driver, Input, Journal, LogJournal, Mark, Member, Output, Recovered, ReplicaId, Role, Vr};
use turborel_test_support::Scratch;
use turborel_test_support::database::{crc32c, os};

use crate::common::{config, ids, options, record, serving};
use crate::driver::{Stepping, parts};

const PRIMARY: ReplicaId = ReplicaId(1);
const BACKUP: ReplicaId = ReplicaId(2);

/// Verifies: [EXTENSION] RULES.md D57 (log retention). A backup told
/// `Retain` lets the records through the position go, as far as they are
/// committed, its journal told, and no further than its window begins. Its
/// standing names the window. A GETSTATE for a position before the window
/// is answered NEEDSTATE. By it the asker has its driver fetch a state
/// transfer, once for the GETSTATE it answers, serving no more meanwhile.
/// Once the transfer is installed at a position, its journal begins after
/// it, its state is written, and it fetches the log after.
#[test]
fn a_replica_lets_committed_records_go_and_fetches_state_when_behind() {
    let mut group = serving(3);
    for n in 1_u64..=5_u64 {
        group.step(PRIMARY, Input::Append(record(&format!("r{n}"))));
        group.settle();
    }
    let retained = group.step(BACKUP, Input::Retain(Lsn(3)));
    assert!(retained.contains(&Output::Retain { through: Lsn(3) }), "{retained:?}");
    assert_eq!(group.node(BACKUP).journal.first(), Lsn(3));
    assert_eq!(group.step(BACKUP, Input::Retain(Lsn(2))), [], "no further back");
    let beyond = group.step(BACKUP, Input::Retain(Lsn(99)));
    assert_eq!(beyond, [Output::Retain { through: Lsn(4) }], "as far as it knows committed: {beyond:?}");
    group.tick();
    group.settle();
    assert_eq!(group.step(BACKUP, Input::Retain(Lsn(99))), [Output::Retain { through: Lsn(5) }], "told the commit");
    // The primary retains too. A backup asking for the log before its
    // window is told it needs the state.
    group.step(PRIMARY, Input::Retain(Lsn(4)));
    let mut third = Vr::new(&config(3), ReplicaId(3), options()).unwrap();
    let get = {
        let mut out = Vec::new();
        third.step(Input::Received { from: PRIMARY, frame: commit_frame(5) }, &mut out);
        out.into_iter().find_map(|o| if let Output::Send { to, frame } = o { (to == PRIMARY).then_some(frame) } else { None })
    };
    let answered = group.step(PRIMARY, Input::Received { from: ReplicaId(3), frame: get.unwrap().to_vec() });
    let need = answered
        .iter()
        .find_map(|o| if let Output::Send { to, frame } = o { (*to == ReplicaId(3)).then_some(frame.clone()) } else { None });
    let need = need.expect("NEEDSTATE");
    assert_eq!(need[0], 9_u8, "the NEEDSTATE tag");
    let mut out = Vec::new();
    third.step(Input::Received { from: PRIMARY, frame: need.to_vec() }, &mut out);
    assert!(out.contains(&Output::FetchState { from: PRIMARY }), "{out:?}");
    assert_eq!(third.standing().status, Status::Transfer);
    // The same NEEDSTATE comes again, the GETSTATE it answers no longer
    // waited on. It moves the replica no more.
    let mut again = Vec::new();
    third.step(Input::Received { from: PRIMARY, frame: need.to_vec() }, &mut again);
    assert!(!again.contains(&Output::FetchState { from: PRIMARY }), "a NEEDSTATE answering no GETSTATE waited on: {again:?}");
    let mut installed = Vec::new();
    third.step(Input::Installed { holds: Lsn(4), records: Vec::new() }, &mut installed);
    assert!(installed.contains(&Output::Retain { through: Lsn(4) }), "{installed:?}");
    assert!(installed.iter().any(|o| matches!(o, Output::PersistState(_))), "{installed:?}");
    assert!(installed.iter().any(|o| matches!(o, Output::Send { to: PRIMARY, .. })), "the log after it asked for: {installed:?}");
    assert_eq!((third.standing().first, third.standing().commit, third.standing().op), (Lsn(4), Lsn(4), Lsn(4)));
}

/// Verifies: [EXTENSION] RULES.md D57 (log retention). A replica made
/// again from a window stands at it, every record through it committed.
/// One whose database holds less fetches the state instead, as
/// `a_view_change_carries_windows` checks.
#[test]
fn a_replica_made_again_from_a_window_stands_at_it_or_fetches_state() {
    let again = Recovered {
        state: Some(state0()),
        first: Lsn(3),
        records: vec![record("r4"), record("r5")],
        marks: std::collections::BTreeMap::new(),
        delivered: Lsn(0),
    };
    let made = Vr::restart(&config(3), BACKUP, options(), again, 1).unwrap();
    let standing = made.standing();
    assert_eq!((standing.first, standing.op, standing.commit, standing.applied), (Lsn(3), Lsn(5), Lsn(3), Lsn(3)));
}

/// VR's state as written in view 0, normal there.
fn state0() -> Vec<u8> {
    let mut bytes = vec![1];
    bytes.extend_from_slice(&[0; 48]);
    bytes.push(0);
    bytes
}

/// A COMMIT frame of view 0 through `commit`, of no beat, as the primary sends it.
fn commit_frame(commit: u64) -> Vec<u8> {
    let mut bytes = vec![3];
    for number in [0_u64, 0_u64, commit, 0_u64] {
        bytes.extend_from_slice(&number.to_le_bytes());
    }
    bytes
}

/// Verifies: [EXTENSION] RULES.md D57 [VRR §4.2]. A view change with
/// windows. The primary crashes and is made again. Its backups'
/// DOVIEWCHANGE carry their windows. The new primary installs the chosen
/// one after its own records before it. Its STARTVIEW carries its window,
/// which a backup that let more go skips through its own. A backup whose
/// commit-number does not reach the primary's window asks for a state
/// transfer instead of taking the view. A replica whose database, opened,
/// holds less than where its window begins fetches the state of the
/// primary of its view, or of another member if the primary is itself,
/// delivering nothing meanwhile.
#[test]
fn a_view_change_carries_windows() {
    let mut group = serving(3);
    for n in 1_u64..=4_u64 {
        group.step(PRIMARY, Input::Append(record(&format!("r{n}"))));
        group.settle();
    }
    for id in ids(3) {
        group.step(id, Input::Retain(Lsn(2)));
    }
    // The third member let more go than the next primary's window. The
    // window it is given begins before its own, and is skipped through it.
    group.step(ReplicaId(3), Input::Retain(Lsn(3)));
    group.crash(PRIMARY, usize::MAX);
    crate::common::run(&mut group, &[BACKUP, ReplicaId(3)], 12_u32, &[PRIMARY]);
    let served = group.node(BACKUP).outputs.iter().any(|o| matches!(o, Output::Role(Role::Primary { view: 1 })));
    assert!(served, "the second member serves view 1: {:?}", group.node(BACKUP).outputs);
    let third = group.node(ReplicaId(3));
    assert_eq!(third.journal.first(), Lsn(3), "the window kept");
    assert_eq!(third.journal.record(Lsn(4)), Some(&record("r4")));
    assert!(
        !third.outputs.iter().any(|o| matches!(o, Output::FetchState { .. })),
        "the window skipped through, no state asked: {:?}",
        third.outputs
    );
    // A replica of a window further back, made again, whose log reaches
    // the window but whose commit-number does not, cannot take the view
    // from the STARTVIEW alone, the records between unverified. It asks
    // for the state.
    let behind = Recovered { state: Some(state0()), records: vec![record("r1"), record("x2"), record("x3")], ..Recovered::default() };
    let mut stale = Vr::restart(&config(3), PRIMARY, options(), behind, 1).unwrap();
    // The STARTVIEW the new primary sent, with its window.
    let start = group
        .node(BACKUP)
        .outputs
        .iter()
        .find_map(|o| if let Output::Send { frame, .. } = o { (frame[0] == 6_u8).then(|| frame.clone()) } else { None });
    let mut out = Vec::new();
    stale.step(Input::Received { from: BACKUP, frame: start.expect("the STARTVIEW").to_vec() }, &mut out);
    assert!(out.contains(&Output::FetchState { from: BACKUP }), "{out:?}");
    // A replica whose database, opened, holds less than where its window
    // begins fetches the state of the primary of its view first. It fetches
    // from another member if the primary is itself, and delivers nothing
    // meanwhile.
    let window = || Recovered {
        state: Some(state0()),
        first: Lsn(5),
        records: vec![record("r6")],
        marks: std::collections::BTreeMap::new(),
        delivered: Lsn(0),
    };
    let mut behind_files = Vr::restart(&config(3), BACKUP, options(), window(), 1).unwrap();
    let mut of_backup = Vec::new();
    behind_files.step(Input::Opened(Lsn(2)), &mut of_backup);
    assert!(of_backup.contains(&Output::FetchState { from: PRIMARY }), "{of_backup:?}");
    assert!(!of_backup.iter().any(|o| matches!(o, Output::Deliver { .. })), "{of_backup:?}");
    let mut primary_behind = Vr::restart(&config(3), PRIMARY, options(), window(), 1).unwrap();
    let mut of_primary = Vec::new();
    primary_behind.step(Input::Opened(Lsn(2)), &mut of_primary);
    assert!(of_primary.contains(&Output::FetchState { from: BACKUP }), "{of_primary:?}");
}

/// Verifies: [EXTENSION] RULES.md D57. A journal kept in a log lets the
/// records through a position go. Opened again, it holds the window, its
/// records from the position after. One kept in a file log drops the
/// segments before the first record kept, once a sync makes the retention
/// durable, and not before (RULES.md D1637). A retention past every
/// record held leaves the journal empty, beginning after it.
#[test]
fn a_journal_lets_records_go_with_its_segments() {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    for at in 1_u64..=4_u64 {
        journal.persist(Lsn(at), &record(&format!("r{at}"))).unwrap();
    }
    journal.persist_state(b"view").unwrap();
    journal.retain(Lsn(2)).unwrap();
    let (mut again, recovered) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(
        recovered,
        Recovered {
            state: Some(b"view".to_vec()),
            first: Lsn(2),
            records: vec![record("r3"), record("r4")],
            marks: std::collections::BTreeMap::new(),
            delivered: Lsn(0)
        }
    );
    again.persist(Lsn(5), &record("r5")).unwrap();
    again.retain(Lsn(9)).unwrap();
    let (_, emptied) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(
        emptied,
        Recovered {
            state: Some(b"view".to_vec()),
            first: Lsn(9),
            records: Vec::new(),
            marks: std::collections::BTreeMap::new(),
            delivered: Lsn(0)
        }
    );

    let scratch = Scratch::new("replication-retention");
    let dir = scratch.path("log");
    let options = FileLogOptions { segment_size: 4096, durability: Durability::None, ..FileLogOptions::default() };
    let files: Arc<dyn Log> = Arc::new(FileLog::create(os(), &dir, crc32c(), options).unwrap());
    let (mut on_files, _) = LogJournal::open(Arc::clone(&files)).unwrap();
    for at in 1_u64..=40_u64 {
        on_files.persist(Lsn(at), &vec![u8::try_from(at).unwrap(); 1000_usize]).unwrap();
    }
    on_files.persist_state(b"view").unwrap();
    let segments = || std::fs::read_dir(&dir).unwrap().count();
    let before = segments();
    assert!(before > 3_usize, "{before} segments");
    on_files.retain(Lsn(30)).unwrap();
    assert_eq!(segments(), before, "none dropped before the retention is durable");
    on_files.sync().unwrap();
    assert!(segments() < before, "segments dropped: {} of {before}", segments());
    let (_, kept) = LogJournal::open(Arc::clone(&files)).unwrap();
    assert_eq!((kept.first, kept.records.len()), (Lsn(30), 10_usize));
    assert_eq!(kept.records[0].to_vec(), vec![31_u8; 1000_usize]);
}

/// Verifies: [DESIGN] RULES.md D3500, D57 (log retention). A journal kept
/// in a log holds its last state and the mark of its first record kept,
/// whatever a retention lets go. Opened again and told to let the records
/// through a position go, made durable by a sync, it cuts the log at the
/// mark of the first record kept, written just before it, and writes the
/// state, written before that, again first. So opened once more it holds
/// the state, and the mark. A journal that wrote the state and the mark
/// itself does the same, and one whose state is past the cut writes it
/// not again. Regression test (R-TEST-7). The cut took the journal's last
/// state, so a replica group whose members all stopped at once found
/// every member recovering and none serving again, and it took the mark
/// of a reconfiguration kept first.
#[test]
fn a_retention_keeps_the_last_state_and_the_first_marks() {
    let mark = |epoch: u64| Mark { epoch, configuration: vec![Member { id: ReplicaId(1), address: "a:1".into() }] };
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    journal.persist(Lsn(1), &record("r1")).unwrap();
    journal.persist_state(b"view").unwrap();
    journal.persist(Lsn(2), &record("r2")).unwrap();
    journal.mark(Lsn(3), &mark(1)).unwrap();
    journal.persist(Lsn(3), &record("r3")).unwrap();
    journal.persist(Lsn(4), &record("r4")).unwrap();
    journal.sync().unwrap();
    // Opened again, it finds where the state and the mark were written.
    let (mut opened, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    opened.retain(Lsn(2)).unwrap();
    opened.sync().unwrap();
    let first_tag = || log.read_from(Lsn(0)).next().unwrap().unwrap().1[0];
    assert_eq!(first_tag(), 5_u8, "the log cut at the mark of the first record kept");
    let (mut again, recovered) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(
        recovered,
        Recovered {
            state: Some(b"view".to_vec()),
            first: Lsn(2),
            records: vec![record("r3"), record("r4")],
            marks: std::collections::BTreeMap::from([(Lsn(3), mark(1))]),
            delivered: Lsn(0)
        }
    );
    // The journal that wrote them keeps them too.
    again.persist_state(b"next view").unwrap();
    again.mark(Lsn(5), &mark(2)).unwrap();
    again.persist(Lsn(5), &record("r5")).unwrap();
    again.retain(Lsn(4)).unwrap();
    again.sync().unwrap();
    assert_eq!(first_tag(), 5_u8, "cut at the mark again");
    let (mut third, kept) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(
        (kept.state, kept.first, kept.marks.keys().copied().collect::<Vec<_>>()),
        (Some(b"next view".to_vec()), Lsn(4), vec![Lsn(5)])
    );
    // A state past the cut is not written again.
    third.persist_state(b"last view").unwrap();
    let entries = || log.read_from(Lsn(0)).count();
    let held = entries();
    third.persist(Lsn(6), &record("r6")).unwrap();
    third.retain(Lsn(4)).unwrap();
    third.sync().unwrap();
    assert_eq!(entries(), held + 2, "the record and the retention alone written");
    assert_eq!(LogJournal::open(log).unwrap().1.state, Some(b"last view".to_vec()));
}

/// A consensus that keeps the positions each `Retain` names.
#[derive(Default)]
struct Retained(Arc<Mutex<Vec<Lsn>>>);

impl Consensus for Retained {
    fn name(&self) -> &'static str {
        "retained"
    }
    fn step(&mut self, input: Input, _out: &mut Vec<Output>) {
        if let Input::Retain(through) = input {
            self.0.lock().unwrap().push(through);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D57. A checkpoint lets the log go through
/// the last position past which the records before the checkpoint hold at
/// least the bytes retained, the record that crosses the bound kept. A
/// retention of no bytes lets every record before it go, and one of more
/// than they hold lets none go. Regression test (R-TEST-7). The record
/// that crossed the bound was let go, so the log kept fewer bytes than
/// its retention said.
#[test]
fn a_checkpoint_keeps_at_least_the_bytes_retained() {
    for (retain_bytes, expected) in [(15_u64, vec![Lsn(2)]), (20, vec![Lsn(2)]), (0, vec![Lsn(4)]), (99, vec![])] {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let consensus = Box::new(Retained(Arc::clone(&kept)));
        let mut held = parts(consensus, Arc::new(Stepping), Arc::new(Unwatched));
        (held.records, held.retain_bytes) = (vec![turborel_replication::Record::from(vec![0_u8; 10]); 4], retain_bytes);
        Driver::new(held).log().truncate_before(Lsn(5)).unwrap();
        assert_eq!(*kept.lock().unwrap(), expected, "retaining {retain_bytes} bytes of four records of 10");
    }
}

/// Verifies: [DESIGN] RULES.md D3800, D57 (log retention). A journal kept
/// in a log, told to let records go while it writes more, cuts the log at
/// the first record each retention keeps. The retentions written after
/// that record and before the last are read after it once it is opened
/// again, each behind where it then knows the journal begins. They tell
/// nothing, so it holds every record the last retention kept. Regression
/// test (R-TEST-7): each was read as the journal begun again, which let
/// go every record before it, so a group killed whole found its members'
/// journals beginning past what their databases held, its acknowledged
/// commits gone, and no member serving.
#[test]
fn a_journal_opened_again_holds_what_its_last_retention_kept() {
    let scratch = Scratch::new("replication-retention-kept");
    let dir = scratch.path("log");
    let options = FileLogOptions { segment_size: 4096, durability: Durability::None, ..FileLogOptions::default() };
    let files: Arc<dyn Log> = Arc::new(FileLog::create(os(), &dir, crc32c(), options).unwrap());
    let (mut journal, _) = LogJournal::open(Arc::clone(&files)).unwrap();
    let body = |at: u64| vec![u8::try_from(at).unwrap(); 1000_usize];
    for at in 1_u64..=10_u64 {
        journal.persist(Lsn(at), &body(at)).unwrap();
    }
    journal.retain(Lsn(2)).unwrap();
    for at in 11_u64..=20_u64 {
        journal.persist(Lsn(at), &body(at)).unwrap();
    }
    journal.retain(Lsn(8)).unwrap();
    journal.sync().unwrap();
    let (_, kept) = LogJournal::open(Arc::clone(&files)).unwrap();
    assert_eq!((kept.first, kept.records.len()), (Lsn(8), 12_usize));
    assert_eq!(kept.records[0].to_vec(), body(9));
    assert_eq!(kept.records[11].to_vec(), body(20));
}

/// A file log of segments of 4096 bytes in `scratch`, and its journal,
/// which holds records of 1000 bytes from 1 until a segment is begun, so
/// the next entry is the first of a segment. It gives the log, the journal
/// and the position of the last record.
fn segment_begun(scratch: &Scratch) -> (Arc<dyn Log>, LogJournal, u64) {
    let options = FileLogOptions { segment_size: 4096, durability: Durability::None, ..FileLogOptions::default() };
    let files: Arc<dyn Log> = Arc::new(FileLog::create(os(), &scratch.path("log"), crc32c(), options).unwrap());
    let (mut journal, _) = LogJournal::open(Arc::clone(&files)).unwrap();
    let segment = |log: &Arc<dyn Log>| log.end().0 >> turborel::log::OFFSET_BITS;
    let mut last = 0_u64;
    while segment(&files) == 0 {
        last += 1;
        journal.persist(Lsn(last), &[1_u8; 1000]).unwrap();
    }
    (files, journal, last)
}

/// Verifies: [DESIGN] RULES.md D4312, D3800, D57 (log retention) [VRR
/// §4.2]. A journal's records past `n`, the last of a full segment, are
/// written in a new one, then truncated by a view change to `n - 1` and
/// written again from `n`. A retention through `n` cuts the log at the
/// record at `n + 1` written again, so the segments before go and the log
/// begins with the records truncated. Opened again, the journal begins at
/// `n` and holds the records written again after it, the retention read
/// after the truncation. Regression test (R-TEST-7): the journal was taken
/// to begin before the first record read, the truncation did not move that
/// back, and the record written again at `n` was refused as one let go
/// (SQLCODE -916), so a member killed with its whole group never started.
#[test]
fn a_journal_cut_before_a_truncation_opens_from_its_retention() {
    let scratch = Scratch::new("replication-retention-truncated");
    let (files, mut journal, n) = segment_begun(&scratch);
    for at in n + 1..=n + 3 {
        journal.persist(Lsn(at), b"stale").unwrap();
    }
    journal.truncate(Lsn(n - 1)).unwrap();
    for at in n..=n + 2 {
        journal.persist(Lsn(at), format!("again {at}").as_bytes()).unwrap();
    }
    journal.retain(Lsn(n)).unwrap();
    journal.sync().unwrap();
    let opened = LogJournal::open(Arc::clone(&files)).map(|(_, r)| (r.first, r.records.iter().map(|r| r.to_vec()).collect::<Vec<_>>()));
    let wanted = vec![format!("again {}", n + 1).into_bytes(), format!("again {}", n + 2).into_bytes()];
    assert_eq!(opened.map_err(|e| e.msg), Ok((Lsn(n), wanted)));
}

/// Verifies: [DESIGN] RULES.md D4312, D3800. A log cut as the test above
/// cuts it, whose records after the truncation skip the record at `n`, is
/// still refused as a journal missing a record (SQLCODE -916). A
/// truncation moves where the journal begins back to itself, and no
/// further, so a gap after it is found.
#[test]
fn a_journal_cut_before_a_truncation_still_refuses_a_gap() {
    let scratch = Scratch::new("replication-retention-gap");
    let (files, mut journal, n) = segment_begun(&scratch);
    for at in n + 1..=n + 3 {
        journal.persist(Lsn(at), b"stale").unwrap();
    }
    journal.truncate(Lsn(n - 1)).unwrap();
    for at in n + 1..=n + 2 {
        journal.persist(Lsn(at), b"skipped one").unwrap();
    }
    journal.retain(Lsn(n)).unwrap();
    journal.sync().unwrap();
    let refused = LogJournal::open(Arc::clone(&files)).err().map(|e| (e.code, e.msg.contains("past the position after the last")));
    assert_eq!(refused, Some((turborel::error::Code::Corrupt, true)));
}

/// Verifies: [DESIGN] RULES.md D4315, D3500, D57 (log retention). A
/// journal on files of small segments holds its state and records filling
/// many. A retention letting every record go, made durable by a sync,
/// cuts the log at its own entry, so the segments before go. Opened again,
/// the journal begins after the last record, holds the state, and takes
/// the next record. Regression test (R-TEST-7): a retention keeping no
/// record cut nothing, so a quiet member at its storage limit, whose every
/// checkpoint let every record go, kept its log and refused changes until
/// its limit was raised.
#[test]
fn a_retention_letting_every_record_go_cuts_the_log() {
    let scratch = Scratch::new("replication-retention-all");
    let dir = scratch.path("log");
    let options = FileLogOptions { segment_size: 4096, durability: Durability::None, ..FileLogOptions::default() };
    let files: Arc<dyn Log> = Arc::new(FileLog::create(os(), &dir, crc32c(), options).unwrap());
    let (mut journal, _) = LogJournal::open(Arc::clone(&files)).unwrap();
    journal.persist_state(b"view").unwrap();
    for at in 1_u64..=40_u64 {
        journal.persist(Lsn(at), &vec![u8::try_from(at).unwrap(); 1000_usize]).unwrap();
    }
    journal.sync().unwrap();
    let segments = || std::fs::read_dir(&dir).unwrap().count();
    let before = segments();
    assert!(before > 3_usize, "{before} segments");
    journal.retain(Lsn(40)).unwrap();
    journal.sync().unwrap();
    assert!(segments() < 3_usize, "segments dropped: {} of {before}", segments());
    let (mut again, kept) = LogJournal::open(Arc::clone(&files)).unwrap();
    assert_eq!((kept.first, kept.records.len(), kept.state), (Lsn(40), 0_usize, Some(b"view".to_vec())));
    again.persist(Lsn(41), b"next").unwrap();
    again.sync().unwrap();
    let (_, next) = LogJournal::open(Arc::clone(&files)).unwrap();
    assert_eq!((next.first, next.records.iter().map(|r| r.to_vec()).collect::<Vec<_>>()), (Lsn(40), vec![b"next".to_vec()]));
}

/// A journal on a log in memory that begins with a retention through 40,
/// as one cut at its retention begins (D4315), then holds records 41 to
/// 45, and then `after` its truncation is told, the records after it
/// written again to 46.
fn retained_then_truncated(after: u64) -> Arc<dyn Log> {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    journal.retain(Lsn(40)).unwrap();
    for at in 41_u64..=45_u64 {
        journal.persist(Lsn(at), format!("r{at}").as_bytes()).unwrap();
    }
    journal.truncate(Lsn(after)).unwrap();
    for at in after + 1..=46_u64 {
        journal.persist(Lsn(at), format!("again {at}").as_bytes()).unwrap();
    }
    log
}

/// Verifies: [DESIGN] RULES.md D4315, D4312, D3800. A journal whose log
/// begins with a retention through 40 and holds records 41 to 45, then a
/// truncation to 42 and the records after written again, opens beginning
/// at 40, the retention's, holding 41 and 42 as first written and the
/// rest as written again. A truncation after a retention moves where the
/// journal begins no further back than the retention.
#[test]
fn a_journal_begun_by_a_retention_keeps_its_start_through_a_truncation() {
    let (_, opened) = LogJournal::open(retained_then_truncated(42)).unwrap();
    let records: Vec<Vec<u8>> = opened.records.iter().map(|r| r.to_vec()).collect();
    let wanted: Vec<Vec<u8>> =
        ["r41", "r42", "again 43", "again 44", "again 45", "again 46"].iter().map(|r| r.as_bytes().to_vec()).collect();
    assert_eq!((opened.first, records), (Lsn(40), wanted));
}

/// Verifies: [DESIGN] RULES.md D4315, D4312. A journal whose log holds a
/// retention through 40 and then a truncation to 35, which no consensus
/// writes as the records a retention lets go are committed, is refused as
/// malformed (SQLCODE -916) rather than taken to begin before what its
/// retention let go.
#[test]
fn a_truncation_below_a_retention_is_refused() {
    let refused =
        LogJournal::open(retained_then_truncated(35)).err().map(|e| (e.code, e.msg.contains("truncates records a retention let go")));
    assert_eq!(refused, Some((turborel::error::Code::Corrupt, true)));
}
