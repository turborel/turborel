//! The mutations of a clean open that reads as much however much a
//! database holds (R-TEST-9, RULES.md D1495, D1496, D1497, D1498). A vector
//! index reopened is opened on first use or by the maintenance job, once,
//! and tried again after a failed open. A table opened reads its zones'
//! segments as each is first asked for, and its directory of groups on
//! first use, which recovery leaves unread when its first page says it
//! holds no group of a load open. A DiskANN index loaded alone
//! reopens with its last code page short. A server's decoy verifier is
//! random, derived from no password (D1499). Recovery's mending looks
//! each entry up, however many rows share its key, and makes every batch
//! of entries on its workers (D1497), taking back no image after of a
//! change past the capture its indexes were reopened by.

use super::super::{Mutation, Package};

/// Where a vector engine is opened on first use.
const DEFERRED: &str = "src/index/vector/deferred.rs";
/// Where a table's zones are read a segment at a time.
const UNREAD: &str = "src/engine/rows/zones/unread.rs";
/// Where a table's directory of groups is read on first use.
const GROUPS: &str = "src/engine/rows/frozen/unread.rs";

/// Each mechanism taken away, which its test must then fail.
pub const OPEN_TIME: [Mutation; 20] = [
    Mutation {
        name: "vector-opened-at-once",
        package: Package::Core,
        breaks: "a vector index reopened is read whole as the database opens",
        file: DEFERRED,
        original: "    pub(crate) fn later(meta: PageId, open: Opener<E>) -> Deferred<E> {\n",
        replacement: "    pub(crate) fn later(meta: PageId, open: Opener<E>) -> Deferred<E> {\n        if let Ok(engine) = open() {\n            return Deferred::now(engine);\n        }\n",
        integration: &[],
        unit: &["index::vector::deferred::tests::a_deferred_engine_opens_on_its_first_use_alone"],
    },
    Mutation {
        name: "vector-deferred-not-due",
        package: Package::Core,
        breaks: "a vector index not yet opened is not due, so the maintenance job never opens it",
        file: DEFERRED,
        original: "self.opened().is_none_or(Engine::maintenance_due)",
        replacement: "self.opened().is_some_and(Engine::maintenance_due)",
        integration: &[],
        unit: &["index::vector::deferred::tests::a_deferred_engine_opens_on_its_first_use_alone"],
    },
    Mutation {
        name: "vector-open-not-work",
        package: Package::Core,
        breaks: "the maintenance job's open of a vector index counts as no work, so it does not go round again",
        file: DEFERRED,
        original: "Ok(worked || fresh)",
        replacement: "Ok(worked)",
        integration: &[],
        unit: &["index::vector::deferred::tests::maintenance_opens_a_deferred_engine_as_work_done"],
    },
    Mutation {
        name: "vector-failed-open-lost",
        package: Package::Core,
        breaks: "a vector index whose open failed is marked opened, and is never tried again",
        file: DEFERRED,
        original: "                *opening = Opening::Waiting(open);\n",
        replacement: "                drop(open);\n                *opening = Opening::Done;\n",
        integration: &[],
        unit: &["index::vector::deferred::tests::a_failed_open_is_tried_again_and_keeps_a_retune"],
    },
    Mutation {
        name: "zones-read-at-open",
        package: Package::Core,
        breaks: "a table opened reads every segment of its zones",
        file: "src/engine/rows/zones/saved.rs",
        original: "self.unread.store(saved, AtomicOrdering::Release);",
        replacement: "self.unread.store(saved, AtomicOrdering::Release);\n        self.read_all();",
        integration: &[],
        unit: &["engine::rows::zones::unread::tests::a_table_opened_reads_a_zones_segment_as_it_is_first_asked"],
    },
    Mutation {
        name: "zones-stand-in-used",
        package: Package::Core,
        breaks: "a zone is changed or read before its segment is, so its saved bounds are lost",
        file: UNREAD,
        original: "        self.read_zone(at);\n        self.slots.get(at)\n",
        replacement: "        self.slots.get(at)\n",
        integration: &[],
        unit: &["engine::rows::zones::unread::tests::a_zone_written_before_its_segment_is_read_holds_both"],
    },
    Mutation {
        name: "zones-read-left-stale",
        package: Package::Core,
        breaks: "a segment read leaves its zones counted stale, so the maintenance job sums them up forever",
        file: UNREAD,
        original: "self.stale.fetch_sub(1, AtomicOrdering::AcqRel);",
        replacement: "drop(&self.stale);",
        integration: &[],
        unit: &["engine::rows::zones::unread::tests::racing_first_asks_read_each_segment_once_and_find_every_row"],
    },
    Mutation {
        name: "groups-read-at-open",
        package: Package::Core,
        breaks: "a table opened reads its directory of groups whole",
        file: GROUPS,
        original: "self.frozen.unread.store(first, Ordering::Release);",
        replacement: "self.frozen.unread.store(first, Ordering::Release);\n        let _ = self.groups();",
        integration: &[],
        unit: &["engine::rows::frozen::unread::tests::a_table_opened_reads_its_groups_directory_on_first_use"],
    },
    Mutation {
        name: "groups-unread-not-due",
        package: Package::Core,
        breaks: "a table whose directory of groups is not read is not due, so the look at maintenance as the database opens reads it",
        file: "src/engine/rows.rs",
        original: "self.groups_unread() || self.gather_wanted()",
        replacement: "self.gather_wanted()",
        integration: &[],
        unit: &["engine::rows::frozen::unread::tests::a_table_opened_reads_its_groups_directory_on_first_use"],
    },
    Mutation {
        name: "groups-doubtful-unread",
        package: Package::Core,
        breaks: "recovery settles the groups of loads open at a crash before the directory naming them is read, so it finds none",
        file: "src/engine/rows/frozen/stamped.rs",
        original: "        self.groups()?;\n        let doubtful",
        replacement: "        let doubtful",
        integration: &[],
        unit: &["db::write::bulk::keyed::tests::a_crash_at_each_point_of_a_group_leaves_its_indexes_whole"],
    },
    Mutation {
        name: "hash-heads-read-at-open",
        package: Package::Core,
        breaks: "a hash table opened reads every segment of its directory",
        file: "src/engine/hash.rs",
        original: "        table.stored = (directory.into_boxed_slice(), shape.buckets());\n",
        replacement: "        table.stored = (directory.into_boxed_slice(), shape.buckets());\n        (0..table.heads.len()).try_for_each(|k| table.slots(k).map(|_| ()))?;\n",
        integration: &[],
        unit: &["engine::hash::heads::tests::a_table_opened_reads_its_directory_a_segment_at_a_time"],
    },
    Mutation {
        name: "hash-heads-set-unread",
        package: Package::Core,
        breaks: "a bucket's first page set before its segment is read starts a segment of none, losing the directory's first pages",
        file: "src/engine/hash/heads.rs",
        original: "        self.slots(k)?.get(at).ok_or_else(missing)?.store(page.0, Ordering::Release);",
        replacement: "        let _ = self.heads.get(k).map(|c| c.get_or_init(|| (0..SEGMENT).map(|_| AtomicU64::new(0)).collect()));\n        self.slots(k)?.get(at).ok_or_else(missing)?.store(page.0, Ordering::Release);",
        integration: &[],
        unit: &["engine::hash::heads::tests::a_first_page_set_before_its_segment_is_read_keeps_the_segments_others"],
    },
    Mutation {
        name: "diskann-code-page-whole",
        package: Package::Core,
        breaks: "a DiskANN index reopened takes its last code page, shorter than a page's worth, as malformed",
        file: "src/engine/diskann/codes.rs",
        original: "let want = total.saturating_sub(all.len()).min(per.saturating_mul(width));",
        replacement: "let want = per.saturating_mul(width);",
        integration: &[],
        unit: &["engine::diskann::tests::an_index_built_by_a_load_alone_reopens"],
    },
    Mutation {
        name: "decoy-derived",
        package: Package::Server,
        breaks: "a server's decoy is the verifier of the empty password, derived as it starts",
        file: "server/src/password.rs",
        original: "Ok(format!(\"${SCHEME}$i={}${}${}${}\", self.iterations(), hex(salt), hex(stored), hex(server)))",
        replacement: "self.make(\"\")",
        integration: &[],
        unit: &["password::tests::a_decoy_checks_no_password_and_derives_nothing"],
    },
    Mutation {
        name: "groups-settled-by-reading",
        package: Package::Core,
        breaks: "recovery reads every table's directory of groups, so a clean open reads more the more groups there are",
        file: GROUPS,
        original: "        if first == 0 {\n            return Ok(false);\n        }\n        Ok(stamped::",
        replacement: "        if first != 0 {\n            return Ok(true);\n        }\n        Ok(stamped::",
        integration: &[],
        unit: &["engine::rows::frozen::unread::tests::recovery_leaves_a_directory_of_no_open_load_unread"],
    },
    Mutation {
        name: "mend-gathers-key-rows",
        package: Package::Core,
        breaks: "mending after a crash gathers every row of a key for each entry it asks of",
        file: "src/index/blink.rs",
        original: "Ok(entry.len() <= self.tree.max_key() && self.tree.get(&entry)?.is_some())",
        replacement: "Ok(entry.len() <= self.tree.max_key() && self.rows(key)?.contains(&row))",
        integration: &[],
        unit: &["db::recovery::tests::mending_reads_as_much_however_many_rows_share_a_key"],
    },
    Mutation {
        name: "mend-last-batch-dropped",
        package: Package::Core,
        breaks: "mending after a crash never makes the entries of its last batch",
        file: "src/db/recovery/mend.rs",
        original: "    fn finish(mut self) -> Result<Vec<MethodMended>> {\n        self.run()?;\n",
        replacement: "    fn finish(self) -> Result<Vec<MethodMended>> {\n",
        integration: &["parallel::builds::mended::recovery_mends_each_index_on_many_threads_as_on_one"],
        unit: &[],
    },
    Mutation {
        name: "take-back-after-image-dropped",
        package: Package::Core,
        breaks: "recovery takes back no image after, so an entry a checkpoint captured of a change undone stays",
        file: "src/db/recovery/mend.rs",
        original: "change.after.iter().filter(|_| held)",
        replacement: "change.after.iter().filter(|_| false)",
        integration: &[
            "recovery::recovery_reads_its_changes_a_segment_at_a_time",
            "checkpoint_phases::crash_loop::every_index_holds_its_tables_rows_after_a_crash_at_random",
        ],
        unit: &[],
    },
    Mutation {
        name: "take-back-capture-ignored",
        package: Package::Core,
        breaks: "recovery looks up the image after of every change, though its indexes hold none past their capture",
        file: "src/db/recovery/analysis.rs",
        original: "self.captured.is_none_or(|at| lsn < at || self.checkpointed.is_some_and(|newest| lsn <= newest))",
        replacement: "self.captured.is_none_or(|_| true)",
        integration: &[],
        unit: &["db::recovery::tests::indexes_reopened_hold_only_changes_before_their_capture"],
    },
    Mutation {
        name: "take-back-later-checkpoint-ignored",
        package: Package::Core,
        breaks: "recovery skips the image after of a change a capture made durable without its image holds",
        file: "src/db/recovery/analysis.rs",
        original: "lsn < at || self.checkpointed.is_some_and(|newest| lsn <= newest)",
        replacement: "lsn < at",
        integration: &["checkpoint_phases::crash_loop::every_index_holds_its_tables_rows_after_a_crash_at_random"],
        unit: &["db::recovery::tests::indexes_reopened_hold_only_changes_before_their_capture"],
    },
];
