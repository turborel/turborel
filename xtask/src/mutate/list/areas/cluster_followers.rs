//! The mutations of a range's followers beside its writer and of its page
//! node started again (RULES.md R-TEST-9, D3740 to D3745, D4285). A
//! follower's lease, the writer heard, the followers offered and served,
//! a follower replayed through the service's own records, a standby's wait
//! and its replay, a drop named at a start and a page node's view, each
//! broken.

use super::super::{Mutation, Package};

/// The test of what a log node hears.
const HEARD: &str = "cluster::logs::followed::tests::a_primary_offers_followers_heard_lately_and_tells_when_it_heard_the_writer";
/// The test of parts spread over a follower.
const SPREAD: &str = "cluster::tests::standby::a_writers_queries_spread_over_its_followers";
/// The test of parts spread over a follower by a writer whose claim ends
/// its log.
const CLAIMED: &str = "cluster::tests::standby::a_writer_whose_claim_ends_its_log_spreads_over_its_followers";
/// The test of a standby taking its range.
const TAKEN: &str = "cluster::tests::standby::a_standby_takes_its_range_when_the_writer_falls_silent";

/// Each mechanism of followers taken away, which its tests must then fail.
pub const CLUSTER_FOLLOWERS: [Mutation; 9] = [
    Mutation {
        name: "followers-lease-kept",
        package: Package::Server,
        breaks: "a follower that stopped asking is offered to the writer for ever",
        file: "server/src/cluster/logs/followed.rs",
        original: "        heard.followers.retain(|_, (_, at)| now.saturating_duration_since(*at) <= lease);\n",
        replacement: "        heard.followers.retain(|_, (_, at)| now.saturating_duration_since(*at) <= lease.saturating_mul(1000));\n",
        integration: &[],
        unit: &[HEARD],
    },
    Mutation {
        name: "followers-writer-unheard",
        package: Package::Server,
        breaks: "a writer asking for its followers is not heard, so it looks silent",
        file: "server/src/cluster/logs/followed.rs",
        original: "        heard.writer = Some((*nonce, now));\n",
        replacement: "        heard.writer = Some((*nonce, since));\n",
        integration: &[],
        unit: &[HEARD],
    },
    Mutation {
        name: "followers-never-offered",
        package: Package::Server,
        breaks: "the writer offers its spreader no follower",
        file: "server/src/cluster/compute.rs",
        original: "            parts.offer(&addresses);\n",
        replacement: "            parts.offer(&addresses[..0]);\n",
        integration: &[],
        unit: &[SPREAD],
    },
    Mutation {
        name: "followers-part-refused",
        package: Package::Server,
        breaks: "a follower's hub finds no database for its own range's part",
        file: "server/src/replication/net/hub.rs",
        original: "        let Some(db) = self.serve.parted(group) else {",
        replacement: "        let Some(db) = self.serve.parted(group.wrapping_add(1)) else {",
        integration: &[],
        unit: &[SPREAD],
    },
    Mutation {
        name: "followers-own-records-awaited",
        package: Package::Server,
        breaks: "a follower that found no record past those it replayed waits for one at the service's own records",
        file: "server/src/cluster/follower.rs",
        original: "        self.db.replayed_through(committed)?;\n",
        replacement: "        self.db.replayed_through(Lsn(0))?;\n",
        integration: &[],
        unit: &[CLAIMED],
    },
    Mutation {
        name: "followers-standby-waits-on",
        package: Package::Server,
        breaks: "a standby waits a thousand times as long, so it never takes a silent writer's range",
        file: "server/src/cluster/follower.rs",
        original: "        if self.follow.standby && silent >= self.config.tick.saturating_mul(ticks) {\n",
        replacement: "        if self.follow.standby && silent >= self.config.tick.saturating_mul(ticks).saturating_mul(1000) {\n",
        integration: &[],
        unit: &[TAKEN],
    },
    Mutation {
        name: "followers-standby-skips-replay",
        package: Package::Server,
        breaks: "a standby replays from its claim, missing the commits between its replay and the claim",
        file: "server/src/cluster/compute.rs",
        original: "        if let Err(e) = writer.serve_from(replayed) {\n",
        replacement: "        if let Err(e) = writer.serve_from(Lsn(writer.log.epoch())) {\n",
        integration: &[],
        unit: &[TAKEN],
    },
    Mutation {
        name: "followers-start-drop-ignored",
        package: Package::Server,
        breaks: "a range CLUSTER.DROP_RANGES names as a page node starts is never dropped",
        file: "server/src/cluster/pages/live.rs",
        original: "        let done = Some(named).filter(|(_, dropped)| none_begun && dropped.trim().is_empty());\n",
        replacement: "        let done = Some(named).filter(|_| none_begun);\n",
        integration: &[],
        unit: &["cluster::tests::restarted::a_page_node_started_again_lets_go_a_range_it_no_longer_names_and_drops_one_named_dropped"],
    },
    Mutation {
        name: "followers-page-primary-shown",
        package: Package::Server,
        breaks: "a page node shows a log primary it does not know",
        file: "server/src/cluster/pages/shown.rs",
        original: "                log_primary: None,\n",
        replacement: "                log_primary: Some(1),\n",
        integration: &[],
        unit: &["cluster::tests::shown::each_kind_of_node_shows_the_cluster_as_it_knows_it"],
    },
];
