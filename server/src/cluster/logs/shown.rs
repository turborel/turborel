//! \[EXTENSION\] What a log node shows of the cluster (RULES.md D3551 to
//! D3553), as `cluster/shown.rs` says. Its nodes are the log nodes of
//! CLUSTER.LOG_NODES, each linked to it in every group it holds, its
//! ranges those groups, and each group's members are as REPLICAS shows a
//! replica group's, the epoch and view its member knows, kept by a watch of
//! the member, and the lags its member measures as primary.

use std::sync::Arc;

use turborel_replication::driver::Watch;
use turborel_replication::{Configuration, Lsn, Record, ReplicaEvent, ReplicaId};

use super::super::shown::{Cluster, GroupRow, NodeRow, RangeKept, RangeRow, SERVING, WAITING, past_zero};
use super::{Groups, Held};
use crate::replication::{LinkSeen, Links, role_of};
use crate::settings::cluster::LOG;

/// \[EXTENSION\] The watch of a group's member, which keeps in its links
/// the epoch the member is in and the view it entered, as a replica's
/// watch keeps them for REPLICAS.
pub(super) struct GroupWatch(pub(super) Arc<Links>);

impl Watch for GroupWatch {
    fn committed(&self, _window: (Lsn, Lsn), _log: &[Record]) {}
    fn serving(&self, _view: u64) {}
    fn stopped(&self) {}
    fn outcome(&self, _at: Lsn, _record: &[u8], _kept: Option<bool>) {}
    fn event(&self, event: &ReplicaEvent) {
        match event {
            ReplicaEvent::ViewChanged { view, primary } => self.0.entered(*view, *primary),
            ReplicaEvent::Reconfigured { epoch, configuration } => self.0.reconfigured(*epoch, configuration),
            ReplicaEvent::FrameRefused { .. }
            | ReplicaEvent::AppendRefused
            | ReplicaEvent::Recovering
            | ReplicaEvent::Recovered { .. }
            | ReplicaEvent::Removed
            | ReplicaEvent::Foreign { .. } => {}
        }
    }
    fn epoch(&self, epoch: u64, configuration: &Configuration) {
        self.0.reconfigured(epoch, configuration);
    }
}

impl Held {
    /// The view its member knows and that view's primary. A member serving
    /// as primary knows its own view. A group that starts in view 0 enters
    /// no view, so a backup knows one only once a view changes.
    fn view(&self) -> Option<(u64, ReplicaId)> {
        let serving = self.member.driver().serving();
        serving.map(|view| (view, self.links.me())).or_else(|| self.links.view())
    }
}

impl Groups {
    /// The groups held, each with its member, in the order of their ranges.
    fn all_held(&self) -> Vec<(u64, Arc<Held>)> {
        let held = self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.iter().map(|(&group, held)| (group, Arc::clone(held))).collect()
    }
}

impl Cluster for Groups {
    fn nodes(&self) -> Vec<NodeRow> {
        let held = self.all_held();
        let ranges: Vec<u64> = held.iter().map(|(group, _)| *group).collect();
        let (me, nodes) = &self.config.members;
        let row = |(&id, address): (&ReplicaId, &String)| {
            // Linked to it in each group, so up if any link is.
            let link = held.iter().fold(LinkSeen::default(), |seen, (_, h)| seen.and(h.links.seen(id)));
            NodeRow { kind: LOG, number: Some(id.0), address: address.clone(), is_self: id == *me, link, ranges: ranges.clone() }
        };
        nodes.iter().map(row).collect()
    }

    fn ranges(&self) -> Vec<RangeRow> {
        let row = |(group, held): (u64, Arc<Held>)| {
            let status = held.member.status();
            let view = held.view();
            let claim = past_zero(status.epoch);
            // A claim is known here once its group committed it, which a
            // primary did, so the range has a writer and a primary.
            let state = if claim.is_some() { SERVING } else { WAITING };
            RangeRow {
                range: group,
                writer: Some(status.leader).filter(|leader| !leader.is_empty()),
                claim,
                log_primary: view.map(|(_, primary)| primary.0),
                view: view.map(|(number, _)| number),
                page_node: None,
                checkpoint: None,
                log_position: Some(status.committed.0),
                state,
                kept: RangeKept::default(),
                tried: (None, None),
            }
        };
        self.all_held().into_iter().map(row).collect()
    }

    fn groups(&self) -> Vec<GroupRow> {
        let mut rows = Vec::new();
        for (group, held) in self.all_held() {
            let (links, driver) = (&held.links, held.member.driver());
            let (me, view, epoch, lags) = (links.me(), held.view(), links.epoch(), driver.lags());
            let confirmed = driver.confirmed_view().is_some();
            for (member, _) in links.members() {
                let is_me = member == me;
                // A primary that knows the others' lags lags itself by none.
                let lag = lags.as_ref().and_then(|lags| if is_me { Some(0) } else { lags.get(&member).map(|l| l.positions) });
                rows.push(GroupRow {
                    range: group,
                    member: member.0,
                    role: role_of(view.map(|(_, primary)| primary == member), !is_me || confirmed),
                    epoch,
                    view: view.map(|(number, _)| number),
                    lag,
                });
            }
        }
        rows
    }
}
