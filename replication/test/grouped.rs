//! A database's directory made the directory of a group of one in place
//! (RULES.md D2932, D2935). The journal is begun where the database's log
//! ended, and the replica made from it serves alone from there, refused a
//! change of members whose new members could not join. The directory
//! changed holds the journal in place of the log and names its member,
//! and a crash part way is settled as the node starts.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{FileFormats, StorePlace};
use turborel::log::{FileLog, FileLogOptions, Log, Lsn, MemoryLog};
use turborel_replication::grouped::{MEMBER_FILE, begin_alone, group_directory, joinable, settle};
use turborel_replication::{Consensus, Input, LogJournal, Member, Output, ReplicaEvent, ReplicaId, Role, Vr};
use turborel_test_support::Scratch;
use turborel_test_support::database::{crc32c, os};

use crate::common::options;

/// The member the tests' node takes.
fn me() -> Member {
    Member { id: ReplicaId(3), address: "localhost:7423".into() }
}

/// A file log of the database's at `dir`, holding three records.
fn log_of_three(dir: &Path) {
    let log = FileLog::create(os(), dir, crc32c(), FileLogOptions::default()).unwrap();
    let mut last = Lsn(0);
    for record in [b"one", b"two", b"six"] {
        last = log.append(record).unwrap();
    }
    log.sync(last).unwrap();
}

/// The records of the file log at `dir`.
fn records_at(dir: &Path) -> Vec<Vec<u8>> {
    let (log, _) = FileLog::open(os(), dir, &[crc32c()], &[], FileLogOptions::default()).unwrap();
    log.read_from(Lsn(0)).map(|read| read.unwrap().1).collect()
}

/// The replica made from a journal begun alone at position 5000, its
/// database holding the log through 4999, once it serves as primary.
fn serving_alone() -> Vr {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (mut journal, _) = LogJournal::open(Arc::clone(&log)).unwrap();
    begin_alone(&mut journal, Lsn(5000), &me()).unwrap();
    drop(journal);
    let (_, recovered) = LogJournal::open(Arc::clone(&log)).unwrap();
    assert_eq!(recovered.first, Lsn(4999));
    assert!(recovered.records.is_empty() && recovered.state.is_some(), "{recovered:?}");
    let mut vr = Vr::restart(&[me()], me().id, options(), recovered, 1).unwrap();
    let mut out = Vec::new();
    vr.step(Input::Opened(Lsn(4999)), &mut out);
    for _ in 0..100_u32 {
        if out.iter().any(|o| matches!(o, Output::Role(Role::Primary { .. }))) {
            break;
        }
        vr.step(Input::Tick, &mut out);
    }
    assert!(out.iter().any(|o| matches!(o, Output::Role(Role::Primary { .. }))), "{}", vr.describe());
    vr
}

/// Verifies: [EXTENSION] RULES.md D2932 [VRR §4.3]. A journal begun alone
/// at position 5000 holds no record, those through 4999 let go, and a
/// state. The replica made again from it, its database holding the log
/// through 4999, changes its view alone and serves as primary, and its
/// first record appended takes position 5000. A journal begun at 0 is
/// refused (-910).
#[test]
fn a_journal_begun_alone_serves_where_the_log_ended() {
    let mut vr = serving_alone();
    let mut out = Vec::new();
    vr.step(Input::Append(b"next".as_slice().into()), &mut out);
    assert!(out.contains(&Output::Assigned(Lsn(5000))), "{out:?}");

    let (mut empty, _) = LogJournal::open(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(begin_alone(&mut empty, Lsn(0), &me()).err().map(|e| e.code), Some(turborel::error::Code::Api));
}

/// Verifies: [EXTENSION] RULES.md D2935 [VRR §4.3, §7]. A change of members
/// lets its new members join only if it keeps f + 1 of the members it
/// names, as a new member recovers from the answers of f + 1. A group of
/// one serving is refused a change to three, which would leave two
/// members recovering with one to answer them, and takes a change to two.
#[test]
fn a_change_its_new_members_could_not_join_is_refused() {
    let cases = [(1, 1, true), (0, 1, false), (1, 2, true), (1, 3, false), (2, 3, true), (2, 4, true), (2, 5, false), (3, 5, true)];
    for (kept, members, can) in cases {
        assert_eq!(joinable(kept, members), can, "{kept} of {members}");
    }
    let mut vr = serving_alone();
    let named =
        |ids: &[u32]| -> Vec<Member> { ids.iter().map(|&id| Member { id: ReplicaId(id), address: format!("localhost:{id}") }).collect() };
    let mut out = Vec::new();
    vr.step(Input::Reconfigure { record: b"three".to_vec(), configuration: named(&[3, 4, 5]) }, &mut out);
    assert_eq!(out, [Output::Event(ReplicaEvent::AppendRefused)]);
    out.clear();
    vr.step(Input::Reconfigure { record: b"two".to_vec(), configuration: named(&[3, 4]) }, &mut out);
    assert!(out.contains(&Output::Assigned(Lsn(5000))), "{out:?}");
}

/// Verifies: [EXTENSION] RULES.md D2932, D3670. A directory whose log
/// holds three records, its member file recording a database kept alone,
/// made a group's through position 9000, holds the journal in `log/`, its
/// records beginning after 8999, and its member file names its member in
/// place of that record. Nothing is left set aside or staged. Settled as
/// its node starts, it gives that member.
#[test]
fn a_directory_made_a_group_holds_the_journal_and_names_its_member() {
    let scratch = Scratch::new("grouped-directory");
    log_of_three(&scratch.path("log"));
    std::fs::write(scratch.path(MEMBER_FILE), "standalone\n").unwrap();
    let fs = os();
    let formats = FileFormats::of(crc32c());
    let place = StorePlace::new(&fs, &scratch.dir, &formats);
    group_directory(&place, Lsn(9000), &me()).unwrap();
    let (log, _) = FileLog::open(os(), &scratch.path("log"), &[crc32c()], &[], FileLogOptions::default()).unwrap();
    let (_, recovered) = LogJournal::open(Arc::new(log)).unwrap();
    assert_eq!((recovered.first, recovered.records.len()), (Lsn(8999), 0));
    assert!(!scratch.path("log.alone").exists() && !scratch.path("log.group").exists() && !scratch.path("member.staged").exists());
    assert_eq!(std::fs::read_to_string(scratch.path(MEMBER_FILE)).unwrap(), "3=localhost:7423\n");
    assert_eq!(settle(&*fs, &scratch.dir).unwrap(), Some(me()));
}

/// Verifies: [EXTENSION] RULES.md D2932. A crash after the log was set
/// aside and before the member file was written leaves a journal in
/// `log/` and the log in `log.alone/`. Settled as the node starts, the log
/// is put back, its three records whole, and the directory names no
/// member, so the database opens alone as it was, whether it has no member
/// file or one recording a database kept alone (RULES.md D3670). A crash
/// after the member file was written leaves the log set aside, and
/// settling removes it and gives the member. A member file recording a
/// member its settings name gives none. A member file not
/// `number=host:port` is refused (-910).
#[test]
fn a_crash_part_way_is_settled_as_the_node_starts() {
    let scratch = Scratch::new("grouped-crash");
    let fs = os();
    log_of_three(&scratch.path("log.alone"));
    log_of_three(&scratch.path("log"));
    std::fs::write(scratch.path("log/stray"), b"a journal cut short").unwrap();
    assert_eq!(settle(&*fs, &scratch.dir).unwrap(), None);
    assert_eq!(records_at(&scratch.path("log")), [b"one".to_vec(), b"two".to_vec(), b"six".to_vec()]);
    assert!(!scratch.path("log.alone").exists() && !scratch.path("log/stray").exists());

    std::fs::write(scratch.path(MEMBER_FILE), "standalone\n").unwrap();
    std::fs::rename(scratch.path("log"), scratch.path("log.alone")).unwrap();
    log_of_three(&scratch.path("log"));
    std::fs::write(scratch.path("log/stray"), b"a journal cut short").unwrap();
    assert_eq!(settle(&*fs, &scratch.dir).unwrap(), None, "a database kept alone");
    assert_eq!(records_at(&scratch.path("log")), [b"one".to_vec(), b"two".to_vec(), b"six".to_vec()]);
    assert!(!scratch.path("log.alone").exists() && !scratch.path("log/stray").exists());

    std::fs::write(scratch.path(MEMBER_FILE), "member\n").unwrap();
    assert_eq!(settle(&*fs, &scratch.dir).unwrap(), None, "a member its settings name");

    log_of_three(&scratch.path("log.alone"));
    std::fs::write(scratch.path(MEMBER_FILE), "3=localhost:7423\n").unwrap();
    assert_eq!(settle(&*fs, &scratch.dir).unwrap(), Some(me()));
    assert!(!scratch.path("log.alone").exists() && scratch.path("log").exists());

    std::fs::write(scratch.path(MEMBER_FILE), "localhost:7423\n").unwrap();
    assert_eq!(settle(&*fs, &scratch.dir).err().map(|e| e.code), Some(turborel::error::Code::Api));
}
