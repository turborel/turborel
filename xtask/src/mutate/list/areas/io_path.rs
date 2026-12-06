//! The mutations of the buffer pool's and pager's I/O path (RULES.md
//! R-TEST-9, D591) cover the pages in use read with no lock, as the free
//! list holds them through allocation, freeing, the free list's record
//! and open; the free runs kept by size (D1122); and the order the file
//! manager tries files in to close one, each key read once (D3690).

use super::super::{Mutation, Package};

/// The pager's test of the pages in use.
const IN_USE: &str = "pages::pages_in_use_are_those_the_free_list_holds";
/// The file manager's test of the keys of eviction's sort.
const READ_ONCE: &str = "files::tests::eviction_reads_each_key_once_before_it_sorts";

/// Mechanisms of the I/O path whose removal must fail their tests.
pub const IO_PATH: [Mutation; 8] = [
    Mutation {
        name: "io-freed-still-in-use",
        package: Package::Core,
        breaks: "a page freed stays in use, so a read or write of it is not refused",
        file: "src/disk/pager/in_use.rs",
        original: "        free.free(extents)?;\n        self.in_use.mark(extents, false);",
        replacement: "        free.free(extents)?;",
        integration: &[IN_USE, "pages::allocation_is_checked_and_freed_pages_are_zeroed"],
        unit: &[],
    },
    Mutation {
        name: "io-trunk-not-in-use",
        package: Package::Core,
        breaks: "the pages the free list's record takes are not in use, though the list holds them so",
        file: "src/disk/pager/sync.rs",
        original: "            self.in_use.mark(&trunk, true);\n",
        replacement: "",
        integration: &[IN_USE],
        unit: &[],
    },
    Mutation {
        name: "io-opened-none-in-use",
        package: Package::Core,
        breaks: "a file opened has no page in use, so every read of it is refused",
        file: "src/disk/pager.rs",
        original: "        pager.in_use.mark(&[Extent { start: PageId(0), count: meta.pages }], true);\n",
        replacement: "",
        integration: &[IN_USE],
        unit: &[],
    },
    Mutation {
        name: "io-trunk-past-the-cut",
        package: Package::Core,
        breaks: "the run ending the file is set aside before the trunk is taken, so a trunk the file grows for is cut off",
        file: "src/disk/pager/sync.rs",
        original: "            let trunk: Vec<Extent> = free.allocate(needed);\n            self.in_use.mark(&trunk, true);\n            // Set aside after the trunk is taken, so the cut never takes it.\n            let trailing = free.take_trailing();\n",
        replacement: "            let trailing = free.take_trailing();\n            let trunk: Vec<Extent> = free.allocate(needed);\n            self.in_use.mark(&trunk, true);\n",
        integration: &["pages::a_trunk_taken_where_the_file_is_cut_survives_the_cut"],
        unit: &[],
    },
    Mutation {
        name: "io-free-twice-in-one-call",
        package: Package::Core,
        breaks: "a free's check lets extents of one call overlap, so a refusal frees the extents before the overlap",
        file: "src/disk/pager/free.rs",
        original: "            if e.start.0 < last_end {",
        replacement: "            if e.start.0 < last_end.min(0) {",
        integration: &[],
        unit: &["disk::pager::free::tests::a_call_freeing_a_page_twice_frees_nothing"],
    },
    Mutation {
        name: "io-free-runs-by-size-stale",
        package: Package::Core,
        breaks: "a free run removed stays among the runs by size, so a later request is given pages in use",
        file: "src/disk/pager/free.rs",
        original: "        self.by_size.remove(&(count, start));\n",
        replacement: "",
        integration: &[],
        unit: &["disk::pager::free::tests::runs_kept_by_size_stay_the_runs"],
    },
    Mutation {
        name: "io-eviction-keys-read-again",
        package: Package::Core,
        breaks: "eviction's sort reads each file's key again at every comparison, so a use during it breaks its order and it panics",
        file: "src/files/evicted.rs",
        original: "    handles.sort_by_cached_key(|(id, h)| {",
        replacement: "    handles.sort_by_key(|(id, h)| {",
        integration: &[],
        unit: &[READ_ONCE, "files::tests::files_used_while_another_evicts_are_sorted_whole"],
    },
    Mutation {
        name: "io-eviction-unsynced-unordered",
        package: Package::Core,
        breaks: "a file with writes not yet synced is closed before files without",
        file: "src/files/evicted.rs",
        original: "        (dirty, used, *id)\n",
        replacement: "        (!dirty, used, *id)\n",
        integration: &[],
        unit: &[READ_ONCE, "files::tests::files_synced_are_closed_before_files_not"],
    },
];
