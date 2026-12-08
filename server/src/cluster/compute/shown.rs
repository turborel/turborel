//! \[EXTENSION\] What a compute node shows of the cluster (RULES.md D3551,
//! D3552), as `cluster/shown.rs` says. Its nodes are the log nodes of
//! CLUSTER.LOG_NODES and the page nodes of CLUSTER.PAGE_NODES, each as its
//! link to it shows it, and itself, every one holding its range as far as
//! it knows. Its range is the one it writes, with the claim it writes
//! under, or the later one of the writer that fenced it, the log node that
//! last answered it as primary and the view that answer named, the page
//! node it last read from and the checkpoint it opened from, and its tries
//! to serve again that failed in a row (RULES.md D4283).

use std::sync::atomic::Ordering;

use super::super::shown::{CLAIMING, Cluster, FENCED, NodeRow, RESTORING, RangeKept, RangeRow, SERVING, WAITING, past_zero};
use super::{Phase, Writer};
use crate::replication::LinkSeen;
use crate::settings::cluster::{COMPUTE, LOG, PAGES};

impl Cluster for Writer {
    fn nodes(&self) -> Vec<NodeRow> {
        let range = self.log.client().group();
        let links = self.log.client().links();
        let log_node = |(id, address): (&turborel_replication::ReplicaId, &String)| NodeRow {
            kind: LOG,
            number: Some(id.0),
            address: address.clone(),
            is_self: false,
            link: links.get(&id.0).copied().unwrap_or_default(),
            ranges: vec![range],
        };
        let mut rows: Vec<NodeRow> = self.log_nodes.iter().map(log_node).collect();
        if let Some(pages) = self.target() {
            let page_node = |(address, link): (String, LinkSeen)| NodeRow {
                kind: PAGES,
                number: None,
                address,
                is_self: false,
                link,
                ranges: vec![range],
            };
            rows.extend(pages.links().into_iter().map(page_node));
        }
        let address = self.address.clone();
        rows.push(NodeRow { kind: COMPUTE, number: None, address, is_self: true, link: LinkSeen::default(), ranges: vec![range] });
        rows
    }

    fn ranges(&self) -> Vec<RangeRow> {
        let client = self.log.client();
        let (log_primary, view) = client.answered();
        // A claim let go as the node claims again is still its latest.
        let own = past_zero(self.log.epoch()).or_else(|| past_zero(self.claimed.load(Ordering::Acquire)));
        let (state, writer, claim) = match self.phase() {
            Phase::Claiming => (CLAIMING, Some(self.address.clone()), own),
            Phase::Serving => (SERVING, Some(self.address.clone()), own),
            Phase::Waiting => (WAITING, Some(self.address.clone()), own),
            Phase::Fenced(epoch, leader) => (FENCED, Some(leader).filter(|l| !l.is_empty()), Some(epoch)),
            Phase::Restoring => (RESTORING, Some(self.address.clone()), own),
        };
        let (failed, last_failure) = self.tried.shown();
        vec![RangeRow {
            range: client.group(),
            writer,
            claim,
            log_primary,
            view,
            page_node: self.target().and_then(|pages| pages.page_node()),
            checkpoint: Some(self.pages.1.load(Ordering::Acquire)),
            log_position: Some(self.log.known_committed().0),
            state,
            kept: RangeKept::default(),
            tried: (Some(failed), last_failure),
        }]
    }
}
