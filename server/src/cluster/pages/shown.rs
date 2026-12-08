//! \[EXTENSION\] What a page node shows of the cluster (RULES.md D3551,
//! D3552), as `cluster/shown.rs` says. Its nodes are the log nodes of
//! CLUSTER.LOG_NODES, each linked to it by the client of every range it
//! keeps, and itself. Its ranges are those it keeps, each with the newest
//! checkpoint its store keeps and the position it replayed the log
//! through, SEEDING while it is seeded from a backup (RULES.md D3607),
//! RESTORING while it is restored in place, from the restore's decision
//! until it opens again (RULES.md D3750, D4101), and serving once opened.
//! It shows no log primary or view, as it reads the log from whichever log
//! node answers, and the primary it last met may be long gone (RULES.md
//! D3745). Of each range open it shows its
//! keep, the bytes of its files as they stand and the bytes of its history
//! its store keeps, as its last checkpoint counted them (RULES.md D3735).

use std::sync::atomic::Ordering;

use turborel::disk::store::HistoryCount;

use super::super::shown::{Cluster, NodeRow, RESTORING, RangeKept, RangeRow, SEEDING, SERVING, WAITING, past_zero};
use super::{Open, Ranges, range_path};
use crate::replication::LinkSeen;
use crate::settings::cluster::{LOG, PAGES};

impl Cluster for Ranges {
    fn nodes(&self) -> Vec<NodeRow> {
        let kept = self.all();
        let ranges: Vec<u64> = kept.iter().map(|range| range.number).collect();
        let linked = |id: u32| {
            let seen = |range: &std::sync::Arc<super::Range>| range.client.links().get(&id).copied().unwrap_or_default();
            kept.iter().fold(LinkSeen::default(), |together, range| together.and(seen(range)))
        };
        let mut rows: Vec<NodeRow> = self
            .config
            .log_nodes
            .iter()
            .map(|(id, address)| NodeRow {
                kind: LOG,
                number: Some(id.0),
                address: address.clone(),
                is_self: false,
                link: linked(id.0),
                ranges: ranges.clone(),
            })
            .collect();
        let address = self.config.listen.clone();
        rows.push(NodeRow { kind: PAGES, number: None, address, is_self: true, link: LinkSeen::default(), ranges });
        rows
    }

    fn ranges(&self) -> Vec<RangeRow> {
        let row = |range: &std::sync::Arc<super::Range>| {
            let open = range.open.get();
            RangeRow {
                range: range.number,
                writer: None,
                claim: None,
                log_primary: None,
                view: None,
                page_node: Some(self.config.listen.clone()),
                checkpoint: open.and_then(|o| past_zero(o.checkpoint.load(Ordering::Acquire))),
                log_position: open.map(|o| o.replayed.load(Ordering::Acquire)),
                state: if range.restoring.load(Ordering::Acquire) {
                    RESTORING
                } else if open.is_some() {
                    SERVING
                } else if range.seeding.load(Ordering::Acquire) {
                    SEEDING
                } else {
                    WAITING
                },
                kept: kept_of(open, range.number, self.keep_of(range.number)),
                tried: (None, None),
            }
        };
        self.all().iter().map(row).collect()
    }
}

/// What range `range` keeps, `open` if it is open: its keep of `keep`
/// seconds, which the node gives its database at its next step, and the
/// bytes of its files and its history as its store counted them, none
/// that cannot be read, is not counted yet, or of a range not open.
fn kept_of(open: Option<&Open>, range: u64, keep: u64) -> RangeKept {
    let Some(open) = open else { return RangeKept { keep_seconds: Some(keep), ..RangeKept::default() } };
    let (path, versions) = (range_path(range), open.fs.versions());
    let current_bytes = versions.and_then(|v| v.file_bytes(&path).ok().flatten());
    let retained_bytes = versions.and_then(|v| match v.history(&path).ok()? {
        HistoryCount::Counted(h) => Some(h.checkpoint_bytes.saturating_add(h.version_bytes)),
        HistoryCount::NoStore | HistoryCount::Uncounted => None,
    });
    RangeKept { keep_seconds: Some(keep), current_bytes, retained_bytes }
}
