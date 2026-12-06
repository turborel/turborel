//! The mutations of a cluster's ranges changed while it runs (RULES.md
//! R-TEST-9, D3600 to D3609). A seed's base and rename, a group begun at a
//! base, a drop at a log node, the settings taken and checked, a writer
//! pinning before it claims, a writer stopping on a range dropped, a
//! follower's watch, who sees a seed's target, a seed's member record, its
//! target and its event, each broken.

use super::super::{Mutation, Package};

/// The test of ranges taken on, let go and dropped.
const LIVE: &str = "cluster::tests::ranges::ranges_are_taken_on_let_go_and_dropped_live";
/// The test of a range seeded.
const SEEDED: &str = "cluster::tests::seeded::a_range_is_seeded_from_a_backup_and_the_archive";
/// The test of a range seeded to a point while its page node runs.
const POINT: &str = "cluster::tests::seeded::a_running_page_node_seeds_a_range_to_a_restore_point";

/// Each mechanism of ranges changed live taken away, which its tests must
/// then fail.
pub const CLUSTER_RANGES: [Mutation; 15] = [
    Mutation {
        name: "ranges-seed-base",
        package: Package::Server,
        breaks: "a seeded group begins at the first of its records, so they stand one past their positions",
        file: "server/src/cluster/pages/seeded.rs",
        original: "    let base = first.checked_sub(2)",
        replacement: "    let base = first.checked_sub(1)",
        integration: &[],
        unit: &[SEEDED],
    },
    Mutation {
        name: "ranges-seed-renamed",
        package: Package::Server,
        breaks: "a range seeded is never moved to its own path, so it is not opened",
        file: "server/src/cluster/pages/seeded.rs",
        original: "    fs.rename(&staged, &pages)?;",
        replacement: "    let _ = (&staged, &pages);",
        integration: &[],
        unit: &[SEEDED],
    },
    Mutation {
        name: "ranges-kept-records",
        package: Package::Core,
        breaks: "a restore's own records are written to a file log, so none are kept",
        file: "src/db/backup/restore.rs",
        original: "        let restored = self.restore_staged(options, &fs, &staged, onto.is_some());",
        replacement: "        let restored = self.restore_staged(options, &fs, &staged, false);",
        integration: &["backups::kept::a_restore_keeps_its_own_records_numbered_past_the_archive"],
        unit: &[],
    },
    Mutation {
        name: "ranges-group-base",
        package: Package::Replication,
        breaks: "a group made at a base keeps its journal from the first position",
        file: "replication/src/service/member.rs",
        original: "                begun_at(&mut journal, &relay, files.base)?;",
        replacement: "                let _ = (&mut journal, &relay);",
        integration: &["service::a_group_made_at_a_base_begins_its_log_after_it"],
        unit: &[],
    },
    Mutation {
        name: "ranges-drop-kept",
        package: Package::Server,
        breaks: "a log node answers a drop done and keeps the group",
        file: "server/src/cluster/logs.rs",
        original: "            return self.dropped(group).map_or_else(",
        replacement: "            return Ok::<(), turborel::error::SqlError>(()).map_or_else(",
        integration: &[],
        unit: &[LIVE],
    },
    Mutation {
        name: "ranges-both-named",
        package: Package::Server,
        breaks: "a range named to keep and to drop both is taken",
        file: "server/src/cluster/pages/live.rs",
        original: "        if let Some(both) = kept.intersection(&dropped).next() {",
        replacement: "        if let Some(both) = kept.intersection(&dropped).next().filter(|_| false) {",
        integration: &[],
        unit: &[LIVE],
    },
    Mutation {
        name: "ranges-settings-unwatched",
        package: Package::Server,
        breaks: "a page node never acts on a change of its ranges' settings",
        file: "server/src/cluster/pages/live.rs",
        original: "            if done.as_ref() == Some(&named) {",
        replacement: "            if done.is_some() || named.0.is_empty() || !named.0.is_empty() {",
        integration: &[],
        unit: &[LIVE],
    },
    Mutation {
        name: "ranges-writer-stays",
        package: Package::Server,
        breaks: "a writer whose range was dropped goes on as though it stood",
        file: "server/src/cluster/compute.rs",
        original: "        if !self.log.client().held_by_none() {",
        replacement: "        if self.log.client().held_by_none() || true {",
        integration: &[],
        unit: &[LIVE],
    },
    Mutation {
        name: "ranges-follower-unwatched",
        package: Package::Server,
        breaks: "a follower's watch ends at once, so it serves only what it held as it started",
        file: "server/src/cluster/follower.rs",
        original: "                None => self.watch_once(),",
        replacement: "                None => self.watch_once() && false,",
        integration: &[],
        unit: &["cluster::tests::ranges::a_follower_serves_a_ranges_reads"],
    },
    Mutation {
        name: "ranges-claim-before-pin",
        package: Package::Server,
        breaks: "a writer claims its range before it pins a checkpoint, so it fences a seed under way",
        file: "server/src/cluster/compute.rs",
        original: concat!(
            "        let (manifest, through) = patiently(&**clock, timing, || PagesTarget::pin(config.range, &pages))?;\n",
            "        // Asked again until a primary takes it, as the log nodes may be\n",
            "        // choosing one; a claim taken twice is the node's own both times.\n",
            "        patiently(&**clock, timing, || writer.log.claim(writer.nonce, &writer.address))?;\n",
        ),
        replacement: concat!(
            "        patiently(&**clock, timing, || writer.log.claim(writer.nonce, &writer.address))?;\n",
            "        let (manifest, through) = patiently(&**clock, timing, || PagesTarget::pin(config.range, &pages))?;\n",
        ),
        integration: &[],
        unit: &["cluster::tests::seeded::a_writer_claims_no_range_while_it_is_seeded"],
    },
    Mutation {
        name: "ranges-seed-seen-by-all",
        package: Package::Server,
        breaks: "every user sees where a range's seed is restored from (RULES.md D3520)",
        file: "server/src/settings/cluster.rs",
        original: "    Definition { seen_by: SeenBy::Backup, ..live_node(name, default, doc) }\n",
        replacement: "    Definition { seen_by: SeenBy::Everyone, ..live_node(name, default, doc) }\n",
        integration: &["settings::a_setting_naming_the_nodes_layout_is_seen_by_whom_acts_on_it"],
        unit: &[],
    },
    Mutation {
        name: "ranges-seed-member",
        package: Package::Core,
        breaks: "a range's restore leaves its directory recorded standalone, so following it is refused",
        file: "src/db/backup/restore.rs",
        original: "        keep.then(|| record_member_file(&**fs, staged, MEMBER)).transpose()?;",
        replacement: "        let _ = keep;",
        integration: &[],
        unit: &[SEEDED],
    },
    Mutation {
        name: "ranges-seed-until",
        package: Package::Server,
        breaks: "a seed recovers to the archive's end whatever its settings name",
        file: "server/src/cluster/pages/seeded.rs",
        original: "        target: seed.until.clone(),",
        replacement: "        target: RecoveryTarget::End,",
        integration: &[],
        unit: &[POINT],
    },
    Mutation {
        name: "ranges-seed-one-target",
        package: Package::Server,
        breaks: "a seed given two targets takes the last and refuses neither",
        file: "server/src/cluster/seeding.rs",
        original: "    if !targets.is_empty() {",
        replacement: "    if targets.len() > 99 {",
        integration: &[],
        unit: &["cluster::tests::a_seed_stops_where_its_settings_say"],
    },
    Mutation {
        name: "ranges-seed-told",
        package: Package::Server,
        breaks: "a range seeded is not told in its page node's log",
        file: "server/src/cluster/pages.rs",
        original: "                    node.tell(&Event::Restored(seeded::restored(range.number, &done)));",
        replacement: "                    let _ = (node, seeded::restored(range.number, &done));",
        integration: &[],
        unit: &[POINT],
    },
];
