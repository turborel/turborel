//! A whole group stopped at once (RULES.md D3500, D57). Three VR replicas,
//! each its journal kept in a file log, serve and let their logs go by
//! retention, which drops the journals' first segments. Then every member
//! stops at once, and each is made again from what its files hold. A
//! majority must serve again, as no member is left that holds more.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;

use turborel::disk::io::Durability;
use turborel::log::{FileLog, FileLogOptions, Log, Lsn};
use turborel_replication::{Consensus, Input, Journal, LogJournal, Output, Record, ReplicaId, Role, Vr};
use turborel_test_support::Scratch;
use turborel_test_support::database::{crc32c, os};

use crate::common::{config, nonce, options};

/// The bytes of a segment of each journal, the least a file log takes, so
/// a few records fill one.
const SEGMENT: u64 = 4096;
/// The records the primary appends, each of `RECORD_BYTES`, several
/// segments of them.
const RECORDS: u64 = 40;
/// The bytes of each record.
const RECORD_BYTES: usize = 600;
/// The position through which every member lets its log go, short of the
/// last so that records are kept and the log is cut before them.
const RETAINED: u64 = 30;
/// The rounds of ticks the members are given to serve again.
const ROUNDS: u32 = 200;

/// A member, its consensus, its journal, how far its database holds the
/// log, the views it served as primary, and whether it serves now. A
/// primary's database holds the records it appended, so it holds what is
/// committed, and a backup's what it was given.
struct Node {
    vr: Vr,
    journal: LogJournal,
    applied: Lsn,
    served: Vec<u64>,
    serving: bool,
}

/// The group, its members by number from 1, and the frames sent and not
/// yet delivered, each its sender, receiver and bytes.
struct Members {
    nodes: Vec<Node>,
    frames: VecDeque<(ReplicaId, ReplicaId, Vec<u8>)>,
}

/// The options of each journal's file log, syncing nothing, as what a
/// test needs is the entries the log holds once reopened.
fn log_options() -> FileLogOptions {
    FileLogOptions { segment_size: SEGMENT, durability: Durability::None, ..FileLogOptions::default() }
}

/// The segment files of the journal in `dir`.
fn segments(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

impl Members {
    /// Steps member `index` with `input`, and carries out what it says
    /// as its driver would. Each step ends with a sync, whose records
    /// durable are told, and a deposed database is opened again holding
    /// what it applied.
    fn step(&mut self, index: usize, input: Input) {
        let me = ReplicaId(u32::try_from(index).unwrap() + 1);
        let mut inputs = VecDeque::from([input]);
        while let Some(next) = inputs.pop_front() {
            let node = &mut self.nodes[index];
            let mut out = Vec::new();
            node.vr.step(next, &mut out);
            for output in out {
                if let Output::Send { to, frame } = &output {
                    self.frames.push_back((me, *to, frame.to_vec()));
                }
                carry(node, &output, &mut inputs);
            }
            inputs.extend(node.journal.sync().unwrap().into_iter().map(Input::Persisted));
        }
    }

    /// Delivers frames until none waits.
    fn settle(&mut self) {
        while let Some((from, to, frame)) = self.frames.pop_front() {
            let index = usize::try_from(to.0).unwrap() - 1;
            self.step(index, Input::Received { from, frame });
        }
    }

    /// Ticks every member once, then settles.
    fn tick(&mut self) {
        for index in 0..self.nodes.len() {
            self.step(index, Input::Tick);
        }
        self.settle();
    }
}

/// Carries out `output` of `node` as its driver would, but a frame sent,
/// which the group queues. What the node is to be told next goes on
/// `inputs`.
fn carry(node: &mut Node, output: &Output, inputs: &mut VecDeque<Input>) {
    match output {
        Output::Persist { at, record } => node.journal.persist(*at, record).unwrap(),
        Output::Truncate { after } => node.journal.truncate(*after).unwrap(),
        Output::Retain { through } => node.journal.retain(*through).unwrap(),
        Output::PersistState(state) => node.journal.persist_state(state).unwrap(),
        Output::Mark { at, mark } => node.journal.mark(*at, mark).unwrap(),
        Output::Deliver { through } => {
            node.applied = *through;
            inputs.push_back(Input::Applied(*through));
        }
        Output::Committed(through) => {
            if node.serving {
                node.applied = node.applied.max(*through);
            }
        }
        Output::Role(Role::Primary { view }) => {
            node.served.push(*view);
            node.serving = true;
        }
        Output::Role(Role::Backup) => {
            node.serving = false;
            inputs.push_back(Input::Opened(node.applied));
        }
        Output::Send { .. }
        | Output::Assigned(_)
        | Output::Outcome { .. }
        | Output::FetchState { .. }
        | Output::Reach(_)
        | Output::Epoch { .. }
        | Output::Retire
        | Output::Lease { .. }
        | Output::HandOver(_)
        | Output::Rejoining
        | Output::Rejoined { .. }
        | Output::Event(_) => {}
    }
}

/// Member `index` of three made from the journal in `dir`, new or as its
/// files hold it, its database opened holding the log through `applied`.
fn made(dir: &Path, index: usize, applied: Lsn) -> Node {
    let me = ReplicaId(u32::try_from(index).unwrap() + 1);
    let log: Arc<dyn Log> = if dir.exists() {
        Arc::new(FileLog::open(os(), dir, &[crc32c()], &[], log_options()).unwrap().0)
    } else {
        Arc::new(FileLog::create(os(), dir, crc32c(), log_options()).unwrap())
    };
    let (journal, recovered) = LogJournal::open(log).unwrap();
    let vr = if recovered == turborel_replication::Recovered::default() {
        Vr::new(&config(3), me, options()).unwrap()
    } else {
        Vr::restart(&config(3), me, options(), recovered, nonce()).unwrap()
    };
    Node { vr, journal, applied, served: Vec::new(), serving: false }
}

/// Verifies: [DESIGN] RULES.md D3500, D57 [VRR §4.3]. A group of three
/// whose members all stop at once, after retention cut each journal past
/// the entry of its last state, serves again once they are made again
/// from their files. Each journal kept its state, so no member is left to
/// recover from the others, and a view change elects a primary.
/// Regression test (R-TEST-7). Retention dropped the segment holding each
/// journal's last state, so every member made again was recovering, none
/// answered another's recovery, and the group never served again.
#[test]
fn a_whole_group_stopped_at_once_after_retention_serves_again() {
    let scratch = Scratch::new("replication-whole-group");
    let dirs: Vec<_> = (1..=3_u32).map(|n| scratch.path(&format!("journal{n}"))).collect();
    let nodes = dirs.iter().enumerate().map(|(index, dir)| made(dir, index, Lsn(0))).collect();
    let mut group = Members { nodes, frames: VecDeque::new() };
    for index in 0..3 {
        group.step(index, Input::Opened(Lsn(0)));
    }
    group.tick();
    assert_eq!(group.nodes[0].served, [0], "the first serves view 0");
    for n in 1..=RECORDS {
        let bytes: Vec<u8> = (0..RECORD_BYTES).map(|i| u8::try_from((i + usize::try_from(n).unwrap()) % 251).unwrap()).collect();
        group.step(0, Input::Append(Record::from(bytes)));
        group.settle();
    }
    for _ in 0..3_u32 {
        group.tick();
    }
    let applied: Vec<Lsn> = group.nodes.iter().map(|n| n.applied).collect();
    assert_eq!(applied, [Lsn(RECORDS); 3], "every member applied every record");
    let before: Vec<usize> = dirs.iter().map(|dir| segments(dir)).collect();
    for index in 0..3 {
        group.step(index, Input::Retain(Lsn(RETAINED)));
    }
    for (dir, held) in dirs.iter().zip(before) {
        assert!(segments(dir) < held, "the journal's first segments dropped: {} of {held}", segments(dir));
    }

    // Every member stops at once, and is made again from its files.
    group.nodes.clear();
    group.frames.clear();
    group.nodes = dirs.iter().zip(&applied).enumerate().map(|(index, (dir, &at))| made(dir, index, at)).collect();
    for (index, &at) in applied.iter().enumerate() {
        group.step(index, Input::Opened(at));
    }
    for _ in 0..ROUNDS {
        if group.nodes.iter().any(|n| !n.served.is_empty()) {
            break;
        }
        group.tick();
    }
    let served: Vec<&Vec<u64>> = group.nodes.iter().map(|n| &n.served).collect();
    assert!(served.iter().any(|views| views.iter().any(|&view| view > 0)), "a member serves a later view: {served:?}");
}
