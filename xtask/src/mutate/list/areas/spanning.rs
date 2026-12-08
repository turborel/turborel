//! The mutations of a spanning database's keyspace, route map, hybrid
//! clock and branches prepared (RULES.md R-TEST-9, D3771, D3772, D3776,
//! D3777, D3779). A key without its tag, an interval holding its end, a
//! range's old bounds kept, a chain of forwards cut short, a gap in the map
//! read as no end, a clock that does not step past its last reading, a
//! range number past the clock's bits taken, a branch prepared ordered one
//! way alone, a branch committed left prepared in its table, a branch that
//! waits for none before it, a branch a crash leaves not kept again, a
//! commit record without its global timestamp, a branch's failed write
//! kept in part, a branch reading past its user's privileges, a writer's
//! claim naming no link address (D3788), branches kept again refusing
//! each other, an index join asking no range for a key of one column, a
//! branch whose prepare record failed to sync left with no one to decide
//! it on either side (D4232), a coordinator's prepared point untold
//! (D4230), a branch kept again holding no table its definitions make
//! (D4233), a definition made again drawing its tables' span tags anew
//! (D4234), an anchor whose commit record was refused keeping a
//! decision, or one whose record failed to sync telling its branches to
//! roll back or answering committed (D4235), a prepared branch whose
//! commit record was refused rolling back alone (D4236), and an anchor
//! letting go of a decision as a branch asks it (D4237), and an anchor
//! that wrote no row committing with no record (D4238), and a branch
//! prepared twice kept again twice (D4239), and a branch whose commit
//! record was refused ended as rolled back (D4310), each broken.

use super::super::{Mutation, Package};

/// The keys' unit tests.
const KEYS: &str = "span::keys::tests::a_rows_key_is_its_tag_then_its_primary_key_ordered_as_sql_compares";
const INTERVALS: &str = "span::keys::tests::an_interval_holds_from_its_least_key_up_to_its_end_alone";
/// The map's unit tests.
const LEARNED: &str = "span::map::tests::a_key_goes_to_the_range_last_learned_to_hold_it";
const FORWARDED: &str = "span::map::tests::a_range_merged_away_is_forwarded_along_its_chain";
const PIECES: &str = "span::map::tests::a_read_is_cut_into_the_pieces_each_range_holds";
/// The clock's unit tests.
const READINGS: &str = "span::clock::tests::a_reading_is_past_every_one_taken_or_seen";
const NAMED: &str = "span::clock::tests::a_clock_names_ranges_below_most_ranges_alone";
/// The branches' tests.
const KEPT_READ: &str = "replicated_state::branches::prepared::a_branch_prepared_keeps_what_it_read_and_wrote";
const ORDERED: &str = "replicated_state::branches::prepared::branches_commit_in_global_order";
const CRASHED: &str = "replicated_state::branches::prepared::a_branch_prepared_outlasts_a_crash";
const PROMOTED: &str = "replicated_state::branches::prepared::a_promoted_standby_keeps_a_branch_prepared";
const FORMAT: &str = "log::record::tests::the_format_is_fixed";
/// The branches served's tests.
const SERVED: &str = "replicated_state::branches::served::a_branch_writes_reads_undoes_and_commits_over_its_link";
const OWN_USER: &str = "replicated_state::branches::served::a_branch_reads_and_writes_only_as_its_user_may";
const LINKED: &str = "cluster::tests::spanned::a_writer_opens_branches_on_another_over_range_links";
const SEVERAL: &str = "cluster::tests::ranged_linked::a_node_of_several_ranges_takes_each_ranges_links_at_one_hub";
const TAGGED: &str = "replicated_state::branches::spanned::a_base_table_takes_a_span_tag_of_its_anchor";
const COORDINATED: &str = "replicated_state::branches::spanned::a_transaction_commits_and_rolls_back_with_its_branches";
/// The tests of prepare records that failed to sync, and of the
/// coordinator's points.
const ANCHOR_UNSYNCED: &str = "replicated_state::branches::unsynced::an_anchor_whose_prepare_record_failed_to_sync_rolls_its_branch_back";
const BRANCH_UNSYNCED: &str = "replicated_state::branches::unsynced::a_branch_whose_prepare_record_failed_to_sync_learns_the_rollback";
const KEPT_HELD: &str = "replicated_state::branches::republished::a_branch_kept_again_holds_the_table_it_made_through_another_crash";
const REMADE_TAGS: &str = "replicated_state::branches::tagged::a_table_made_again_after_a_crash_keeps_its_span_tag";
const UNWRITTEN: &str = "replicated_state::branches::unwritten::a_coordinator_whose_commit_record_was_not_written_keeps_no_decision";
const UNSYNCED_TOLD: &str =
    "replicated_state::branches::unwritten::a_coordinator_whose_commit_record_failed_to_sync_tells_no_branch_to_roll_back";
const REFUSED_KEPT: &str = "replicated_state::branches::unwritten::a_branch_whose_commit_record_was_refused_stays_to_be_decided";
const ASKED_KEPT: &str = "replicated_state::branches::prepared::an_anchor_keeps_its_decision_until_the_branch_asking_has_committed";
const READER_DECIDED: &str = "replicated_state::branches::prepared::an_anchor_that_wrote_no_row_keeps_its_decision_through_a_crash";
const REKEPT_ONCE: &str = "replicated_state::branches::rekept::a_branch_prepared_twice_in_the_log_is_kept_again_once";
const POINTS: &str = "cluster::tests::swept::a_coordinator_killed_at_each_point_of_its_commit_leaves_one_decision";
/// An index join's test.
const JOINED: &str = "replicated_state::branches::reached::a_join_asks_each_range_its_keys_together";
/// A transaction of its own range alone's test.
const ALONE: &str = "replicated_state::branches::routed::a_transaction_of_its_own_range_alone_commits_with_no_prepare";
/// The decisions' tests.
const TOLD_BY_ANCHOR: &str = "replicated_state::branches::decided::a_commit_lost_on_its_link_is_learned_from_the_anchor";
const ANCHORED: &str = "replicated_state::branches::prepared::an_anchor_keeps_its_decision_until_every_range_learned_it";

/// Each mechanism of the keyspace, the map and the clock taken away, which
/// its tests must then fail.
pub const SPANNING: [Mutation; 37] = [
    Mutation {
        name: "span-key-tag",
        package: Package::Core,
        breaks: "a row's key leaves out its table's tag, so tables' keys mix",
        file: "src/span/keys.rs",
        original: "    let mut key = table_start(tag);",
        replacement: "    let mut key = Vec::new();",
        integration: &[],
        unit: &[KEYS],
    },
    Mutation {
        name: "span-interval-end",
        package: Package::Core,
        breaks: "an interval holds its end, so two ranges hold the key between them",
        file: "src/span/keys.rs",
        original: "self.high.as_deref().is_none_or(|high| key < high)",
        replacement: "self.high.as_deref().is_none_or(|high| key <= high)",
        integration: &[],
        unit: &[INTERVALS],
    },
    Mutation {
        name: "span-map-overlap",
        package: Package::Core,
        breaks: "a range learned keeps what others were thought to hold of its keys",
        file: "src/span/map.rs",
        original: "*r != range && !keys.overlaps(&Interval { low: low.clone(), high: high.clone() })",
        replacement: "*r != range",
        integration: &[],
        unit: &[LEARNED],
    },
    Mutation {
        name: "span-map-forwards",
        package: Package::Core,
        breaks: "a chain of forwards is cut one short of its bound",
        file: "src/span/map.rs",
        original: "        for _ in 0..=FORWARDS {",
        replacement: "        for _ in 0..FORWARDS {",
        integration: &[],
        unit: &[FORWARDED],
    },
    Mutation {
        name: "span-map-gap",
        package: Package::Core,
        breaks: "a gap no range is known to hold runs to the end of the read, over ranges past it",
        file: "src/span/map.rs",
        original: "        (None, next)",
        replacement: "        (None, None)",
        integration: &[],
        unit: &[PIECES],
    },
    Mutation {
        name: "span-clock-step",
        package: Package::Core,
        breaks: "a reading does not step past the last, so two readings of a standing wall clock tie",
        file: "src/span/clock.rs",
        original: "(last.saturating_add(RANGE_SPAN) & !RANGE_MASK) | self.range",
        replacement: "(last & !RANGE_MASK) | self.range",
        integration: &[],
        unit: &[READINGS],
    },
    Mutation {
        name: "span-clock-ranges",
        package: Package::Core,
        breaks: "a range numbered at the clock's bound is given a clock naming range 0",
        file: "src/span/clock.rs",
        original: "        if range >= MOST_RANGES {",
        replacement: "        if range > MOST_RANGES {",
        integration: &[],
        unit: &[NAMED],
    },
    Mutation {
        name: "span-branch-either-way",
        package: Package::Core,
        breaks: "a branch prepared is ordered only as a later commit, so a transaction writing what it read commits beside it",
        file: "src/engine/rows/mvcc/commit.rs",
        original: "            let held = other.at >= KEPT_AGAIN\n",
        replacement: "            let held = other.at >= KEPT_AGAIN && false\n",
        integration: &[KEPT_READ],
        unit: &[],
    },
    Mutation {
        name: "span-branch-moved",
        package: Package::Core,
        breaks: "a branch committed is validated again and left prepared in its table, refusing every later reader of its rows",
        file: "src/engine/rows/mvcc/commit.rs",
        original: "            if open.prepared {",
        replacement: "            if open.prepared && false {",
        integration: &[ORDERED],
        unit: &[],
    },
    Mutation {
        name: "span-branch-order",
        package: Package::Core,
        breaks: "a branch commits as soon as it is told, before a branch undecided ahead of it in the global order",
        file: "src/txn/branches.rs",
        original: "            if before.is_empty() {",
        replacement: "            if before.is_empty() || true {",
        integration: &[ORDERED],
        unit: &[],
    },
    Mutation {
        name: "span-branch-kept",
        package: Package::Core,
        breaks: "a branch a crash or a promotion left prepared is forgotten, so its transaction's decision finds nothing",
        file: "src/db/recovery/branches.rs",
        original: "st.tx.branches.take_left().into_iter().try_for_each(",
        replacement: "st.tx.branches.take_left().into_iter().take(0).try_for_each(",
        integration: &[CRASHED, PROMOTED],
        unit: &[],
    },
    Mutation {
        name: "span-commit-global",
        package: Package::Core,
        breaks: "a commit record leaves out its global timestamp, so a range's clock may read below one committed",
        file: "src/log/record/marks.rs",
        original: "    out.put_u64(global);",
        replacement: "    let _ = global;",
        integration: &[],
        unit: &[FORMAT],
    },
    Mutation {
        name: "span-served-write-whole",
        package: Package::Core,
        breaks: "a branch's write that fails keeps the changes made before the failure, a row its key refused among them",
        file: "src/db/rollback/branch/served/keyed.rs",
        original: "            Err(e) => Err(st.undo_to(&tx, mark, &e).err().unwrap_or(e)),",
        replacement: "            Err(e) => {\n                tx.release_mark(mark);\n                Err(e)\n            }",
        integration: &[SERVED],
        unit: &[],
    },
    Mutation {
        name: "span-served-user",
        package: Package::Core,
        breaks: "a branch reads by key a table its user holds no privilege on",
        file: "src/db/rollback/branch/served/keyed.rs",
        original: "        if !privileges(st, open, table).0.select {\n            return Err(not_allowed(\"SELECT\", table));\n        }\n        if let (Some(bounds), Some(keyed))",
        replacement: "        if false {\n            return Err(not_allowed(\"SELECT\", table));\n        }\n        if let (Some(bounds), Some(keyed))",
        integration: &[OWN_USER],
        unit: &[],
    },
    Mutation {
        name: "span-hub-range",
        package: Package::Server,
        breaks: "a node of several ranges serves a range link by its first range, not the one it asks",
        file: "server/src/replication/net/hub.rs",
        original: ".get(&asked).cloned();",
        replacement: ".values().next().cloned();",
        integration: &[],
        unit: &[SEVERAL],
    },
    Mutation {
        name: "span-claim-link",
        package: Package::Server,
        breaks: "a writer's claim names no link address, so no other writer finds it",
        file: "server/src/cluster/compute.rs",
        original: "writer.log.claim(writer.nonce, (&writer.address, &writer.link))",
        replacement: "writer.log.claim(writer.nonce, (&writer.address, \"\"))",
        integration: &[],
        unit: &[LINKED],
    },
    Mutation {
        name: "span-commit-branches",
        package: Package::Core,
        breaks: "a transaction with branches commits on its own range alone, its branches rolled back as their links close",
        file: "src/txn/spanned.rs",
        original: "            (Some(mut spanned), staged) => commit::committed(self, tx, &mut spanned, (staged, publish)),",
        replacement: "            (Some(_), _) => self.commit(tx),",
        integration: &[COORDINATED],
        unit: &[],
    },
    Mutation {
        name: "span-commit-alone",
        package: Package::Core,
        breaks: "a transaction that opened no branch prepares and logs a prepare record, as one with branches does",
        file: "src/txn/spanned.rs",
        original: "        match (tx.spanned(Option::take)?.filter(|spanned| !spanned.branches.is_empty()), staged) {",
        replacement: "        match (tx.spanned(Option::take)?, staged) {",
        integration: &[ALONE],
        unit: &[],
    },
    Mutation {
        name: "span-tag-past-held",
        package: Package::Core,
        breaks: "a node draws a tag its catalog already holds, so two tables share one run of keys",
        file: "src/span/link.rs",
        original: "        let floor = held.filter(|t| t >> COUNTER_BITS == own).fold(anchor, u64::max);",
        replacement: "        let floor = held.filter(|_| false).fold(anchor, u64::max);",
        integration: &[TAGGED],
        unit: &[],
    },
    Mutation {
        name: "span-tag-given",
        package: Package::Core,
        breaks: "a range running another node's definition draws its own tag, so the table's keys differ between ranges",
        file: "src/span/link.rs",
        original: "        if let Some(&given) = self.given.lock().unwrap_or_else(PoisonError::into_inner).get(name) {",
        replacement: "        if let Some(given) = None::<u64> {",
        integration: &[TAGGED],
        unit: &[],
    },
    Mutation {
        name: "span-decision-kept",
        package: Package::Core,
        breaks: "an anchor keeps no decision of a transaction it committed, so a branch that lost its COMMIT is told it rolled back",
        file: "src/txn/branches.rs",
        original: "                self.decide(name, global, &branch.ranges);\n",
        replacement: "",
        integration: &[TOLD_BY_ANCHOR, ANCHORED],
        unit: &[],
    },
    Mutation {
        name: "span-decision-replayed",
        package: Package::Core,
        breaks: "a decision kept is lost at a crash, so a range asking after it is told its transaction rolled back",
        file: "src/db/recovery.rs",
        original: "                    self.snapshot()?.tx.branches.decide(&name, global, &ranges);\n",
        replacement: "                    drop((name, global, ranges));\n",
        integration: &[ANCHORED],
        unit: &[],
    },
    Mutation {
        name: "span-kept-again-apart",
        package: Package::Core,
        breaks: "branches kept again after a crash refuse each other, so a second one fails the database's opening",
        file: "src/engine/rows/mvcc/commit.rs",
        original: "                && !(at == KEPT_AGAIN && other.at == KEPT_AGAIN)\n",
        replacement: "",
        integration: &[CRASHED],
        unit: &[],
    },
    Mutation {
        name: "span-join-one-column",
        package: Package::Core,
        breaks: "an index join asks no other range for a key of one column, so it finds none of their rows",
        file: "src/exec/join/indexed/spanned.rs",
        original: "            Some(Probe::Compare { op: CompOp::Eq, value }) => vec![value],\n",
        replacement: "            Some(Probe::Compare { op: CompOp::Eq, value: _ }) => return Ok(None),\n",
        integration: &[JOINED],
        unit: &[],
    },
    Mutation {
        name: "span-anchor-unsynced-kept",
        package: Package::Core,
        breaks: "an anchor whose prepare record failed to sync keeps its branch prepared, and its locks, with no one to decide it",
        file: "src/txn/spanned/commit.rs",
        original: "            drop(st.rollback_prepared(&spanned.name));\n",
        replacement: "",
        integration: &[ANCHOR_UNSYNCED],
        unit: &[],
    },
    Mutation {
        name: "span-branch-unsynced-ended",
        package: Package::Core,
        breaks: "a branch whose prepare record failed to sync ends its link's service, so it hears no decision and asks for none",
        file: "src/db/rollback/branch/served.rs",
        original: "        return Ok(Next::Prepared);\n",
        replacement: "        return Ok(Next::Ended);\n",
        integration: &[BRANCH_UNSYNCED],
        unit: &[],
    },
    Mutation {
        name: "span-kept-definitions-unheld",
        package: Package::Core,
        breaks: "a branch kept again holds no table its definitions make, so another transaction makes one of that name",
        file: "src/db/recovery/branches.rs",
        original: "        st.acquire_name(&tx, &name, LockMode::Exclusive)?;\n",
        replacement: "",
        integration: &[KEPT_HELD],
        unit: &[],
    },
    Mutation {
        name: "span-tags-not-given-back",
        package: Package::Core,
        breaks: "a definition made again from the log draws its tables' span tags anew, or takes 0 with no ranger",
        file: "src/db/ddl/tagged.rs",
        original: "            self.jobs.ranging().give(tags.clone());\n",
        replacement: "",
        integration: &[REMADE_TAGS],
        unit: &[],
    },
    Mutation {
        name: "span-unwritten-decision-kept",
        package: Package::Core,
        breaks: "an anchor whose commit record was refused keeps a decision to commit, so a branch asking it commits what was undone",
        file: "src/txn/branches.rs",
        original: "        self.tx.branches.ended(name, recorded.then_some(global));\n",
        replacement: "        self.tx.branches.ended(name, Some(global));\n",
        integration: &[UNWRITTEN],
        unit: &[],
    },
    Mutation {
        name: "span-unsynced-commit-aborted",
        package: Package::Core,
        breaks: "a coordinator whose commit record failed to sync tells its branches to roll back, though the record may stand",
        file: "src/txn/spanned/commit.rs",
        original: "        if !recorded {\n",
        replacement: "        if true {\n",
        integration: &[UNSYNCED_TOLD],
        unit: &[],
    },
    Mutation {
        name: "span-branch-refused-rolled-back",
        package: Package::Core,
        breaks: "a prepared branch whose commit record was refused ends rolled back alone, its database taking changes on",
        file: "src/txn/end.rs",
        original: "                if kept && !*recorded {\n",
        replacement: "                if false {\n",
        integration: &[REFUSED_KEPT],
        unit: &[],
    },
    Mutation {
        name: "span-asked-decision-learned",
        package: Package::Core,
        breaks: "an anchor takes a branch's asking for its having learned the decision, so a branch whose commit failed is answered rolled back",
        file: "src/txn/branches/decided.rs",
        original: "        if let Some(global) = lock(&self.decided).ok().and_then(|decided| decided.get(name).map(|d| d.global)) {\n",
        replacement: "        if let Some((global, _)) = self.learned(name, 2) {\n",
        integration: &[ASKED_KEPT],
        unit: &[],
    },
    Mutation {
        name: "span-unsynced-decision-kept",
        package: Package::Core,
        breaks: "an anchor whose commit record failed to sync answers committed, though the record may be lost",
        file: "src/txn/branches.rs",
        original: "        let in_doubt = recorded && ended.is_err() && self.tx.stopped_by().is_some();\n",
        replacement: "        let in_doubt = false;\n",
        integration: &[UNSYNCED_TOLD],
        unit: &[],
    },
    Mutation {
        name: "span-rekept-twice",
        package: Package::Core,
        breaks: "a branch prepared twice in the log, its old transaction never ended, is kept again twice",
        file: "src/db/recovery/branches.rs",
        original: "            if let Some(at) = left.iter().position(|b| b.name == name) {\n",
        replacement: "            if let Some(at) = left.iter().position(|b| b.name == name && b.tx == tx) {\n",
        integration: &[REKEPT_ONCE],
        unit: &[],
    },
    Mutation {
        name: "span-refused-branch-ended",
        package: Package::Core,
        breaks: "a branch whose commit record was refused is ended as rolled back, so a fellow asking it rolls back a committed transaction",
        file: "src/txn/branches.rs",
        original: "let in_doubt = (recorded || !anchor) && ended.is_err()",
        replacement: "let in_doubt = recorded && ended.is_err()",
        integration: &[REFUSED_KEPT],
        unit: &[],
    },
    Mutation {
        name: "span-reader-anchor-unrecorded",
        package: Package::Core,
        breaks: "an anchor's branch that wrote no row commits with no commit record, so its decision is lost to a crash",
        file: "src/txn/end.rs",
        original: "            (mem::take(&mut st.joined), st.wrote || st.logged)\n",
        replacement: "            (mem::take(&mut st.joined), st.wrote)\n",
        integration: &[READER_DECIDED],
        unit: &[],
    },
    Mutation {
        name: "span-point-prepared-untold",
        package: Package::Server,
        breaks: "a coordinator tells no ranger its prepare record synced, so no simulated node is killed there",
        file: "src/txn/spanned/commit.rs",
        original: "    spanned.ranger.reached(Point::Prepared);\n",
        replacement: "",
        integration: &[],
        unit: &[POINTS],
    },
];
