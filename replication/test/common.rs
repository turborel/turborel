//! Fixtures of replication's tests. They are groups of VR replicas, on the
//! group of `turborel-test-support`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use turborel::error::{Code, SqlError};
use turborel_replication::{
    Configuration, Consensus, Driver, Input, Lsn, Member, Output, Recovered, ReplicaEvent, ReplicaId, Vr, VrOptions,
};
use turborel_test_support::replication::{Group, configuration};

/// Replicas 1 to `count`.
pub fn ids(count: u32) -> Vec<ReplicaId> {
    (1..=count).map(ReplicaId).collect()
}

/// The configuration of a group of `count` replicas, numbered from 1, at
/// no address.
pub fn config(count: u32) -> Vec<Member> {
    configuration(&ids(count))
}

/// The options of the tests. A heartbeat goes every 2 ticks, a view change
/// begins after 10, 8 records are sent again, and reads are confirmed for 5.
pub fn options() -> VrOptions {
    VrOptions { heartbeat_ticks: 2, view_timeout_ticks: 10, resend_records: 8, lease_ticks: 5 }
}

/// A group of `count` VR replicas, numbered from 1, with instant disks.
pub fn vr_group(count: u32) -> Group {
    Group::new(&ids(count), Arc::new(make_vr))
}

/// The nonces of the recoveries made here, each once.
static NONCES: AtomicU64 = AtomicU64::new(1);

/// A nonce no replica made here had.
pub fn nonce() -> u64 {
    NONCES.fetch_add(1, Ordering::Relaxed)
}

/// A VR replica, new or made again from its journal.
pub fn make_vr(members: &[Member], me: ReplicaId, recovered: Option<Recovered>) -> Box<dyn Consensus> {
    Box::new(match recovered {
        None => Vr::new(members, me, options()).unwrap(),
        Some(recovered) => Vr::restart(members, me, options(), recovered, nonce()).unwrap(),
    })
}

/// A consensus that is never told what the links speak, as one that knows
/// nothing of their capabilities (RULES.md D1682).
struct Untold(Box<dyn Consensus>);

impl Consensus for Untold {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        self.0.step(input, out);
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
    fn changing_view(&self) -> bool {
        self.0.changing_view()
    }
    fn failed(&self) -> Option<SqlError> {
        self.0.failed()
    }
    fn progress(&self) -> Option<(Lsn, Vec<(ReplicaId, Lsn)>)> {
        self.0.progress()
    }
}

/// A VR replica as `make_vr` makes it, never told what the links speak.
pub fn make_vr_untold(members: &[Member], me: ReplicaId, recovered: Option<Recovered>) -> Box<dyn Consensus> {
    Box::new(Untold(make_vr(members, me, recovered)))
}

/// A group of `count` VR replicas whose first has begun to serve as
/// primary of view 0.
pub fn serving(count: u32) -> Group {
    let mut group = vr_group(count);
    group.tick();
    group.settle();
    group
}

/// The `Committed` positions among `outputs`.
pub fn committed(outputs: &[Output]) -> Vec<u64> {
    outputs.iter().filter_map(|o| if let Output::Committed(at) = o { Some(at.0) } else { None }).collect()
}

/// A record of the tests, `text` as bytes.
pub fn record(text: &str) -> turborel_replication::Record {
    turborel_replication::Record::from(text.as_bytes())
}

/// Ticks replicas `ids`, `times` times each, delivering frames between
/// ticks but those to or from `cut`, which are lost.
pub fn run(group: &mut Group, ids: &[ReplicaId], times: u32, cut: &[ReplicaId]) {
    for _ in 0..times {
        for &id in ids {
            group.step(id, Input::Tick);
        }
        settle_without(group, cut);
    }
}

/// Delivers frames until none waits, those to or from `cut` lost.
pub fn settle_without(group: &mut Group, cut: &[ReplicaId]) {
    loop {
        group.drop_frames(|f| cut.contains(&f.from) || cut.contains(&f.to));
        if !group.deliver() {
            return;
        }
    }
}

/// The views replica outputs say it served as primary in.
pub fn served(outputs: &[Output]) -> Vec<u64> {
    outputs
        .iter()
        .filter_map(|o| if let Output::Role(turborel_replication::Role::Primary { view }) = o { Some(*view) } else { None })
        .collect()
}

/// The members `ids`, each at an address of its own.
pub fn members(ids: &[u32]) -> Configuration {
    ids.iter().map(|&id| Member { id: ReplicaId(id), address: format!("db{id}:7423") }).collect()
}

/// The epochs `outputs` told entered, each with its members' numbers.
pub fn epochs(outputs: &[Output]) -> Vec<(u64, Vec<u32>)> {
    outputs
        .iter()
        .filter_map(|o| {
            if let Output::Event(ReplicaEvent::Reconfigured { epoch, configuration }) = o {
                Some((*epoch, configuration.iter().map(|m| m.id.0).collect()))
            } else {
                None
            }
        })
        .collect()
}

/// Ticks every replica `times` times, delivering frames between ticks but
/// those over the links `cut`, each a pair of replica numbers, lost both
/// ways (RULES.md D4182).
pub fn run_parted(group: &mut Group, times: u32, cut: &[(u32, u32)]) {
    let over = |from: ReplicaId, to: ReplicaId| cut.iter().any(|&(a, b)| (from.0, to.0) == (a, b) || (from.0, to.0) == (b, a));
    for _ in 0..times {
        group.tick();
        loop {
            group.drop_frames(|f| over(f.from, f.to));
            if !group.deliver() {
                break;
            }
        }
    }
}

/// A member's driver, settled as the member goes, at a test's end or as a
/// failing test unwinds. The member's database then closes as a node's
/// does, its driver's export let go and the syncs of its log failed
/// (RULES.md D2936). Unsettled, the driver keeps the export it serves and
/// no job of the closing database turns it again, so the close waits on
/// the checkpoint the export holds off for good, and a failing test hangs
/// rather than failing.
pub struct Settles(pub Arc<Driver>);

impl Drop for Settles {
    fn drop(&mut self) {
        self.0.settle(SqlError::new(Code::Api, "[TOOL] the test ends"));
    }
}
