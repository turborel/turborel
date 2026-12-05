//! The mutations of the remarks COMMENT ON sets (R-TEST-9, RULES.md D3580
//! to D3586). Each takes away one mechanism. An empty text taking the
//! remark away, the remarks of dropped objects taken away, a table's and a
//! column's remarks moved by a rename, the image's section of remarks read
//! back, a schema's owner alone remarking on its objects, and a user
//! dropped taking its remark along.

use super::super::{Mutation, Package};

/// Every kind and its view.
const KINDS: &str = "comments::every_kind_takes_a_remark_its_view_shows";
/// Drops and renames.
const DROPS: &str = "comments::a_remark_goes_with_its_object_and_follows_a_rename";
/// A crash, a checkpoint and a close.
const KEPT: &str = "comments::remarks_are_kept_through_a_crash_a_checkpoint_and_a_close";
/// The rights.
const RIGHTS: &str = "comments::only_who_may_alter_an_object_remarks_on_it";
/// The unit test of setting and moving.
const MOVED: &str = "catalog::comments::tests::remarks_are_replaced_removed_and_moved_by_a_rename";

/// Each mechanism taken away, which its tests must then fail.
pub const REMARKS: [Mutation; 7] = [
    Mutation {
        name: "remarks-empty-kept",
        package: Package::Core,
        breaks: "an empty remark is kept as a text, not taken away as NULL is (RULES.md D3580)",
        file: "src/catalog/comments.rs",
        original: "        match text.filter(|t| !t.is_empty()) {\n",
        replacement: "        match text {\n",
        integration: &[KINDS],
        unit: &[MOVED],
    },
    Mutation {
        name: "remarks-never-pruned",
        package: Package::Core,
        breaks: "the remark of a dropped object stays, so an object made again of its name has it (RULES.md D3583)",
        file: "src/db/comments.rs",
        original: "        if comments.retain(|k| self.comment_stands(k)) {\n",
        replacement: "        if false && comments.retain(|k| self.comment_stands(k)) {\n",
        integration: &[DROPS, KEPT],
        unit: &[],
    },
    Mutation {
        name: "remarks-rename-table-lost",
        package: Package::Core,
        breaks: "a table renamed leaves its remarks under the old name, where they are taken away (RULES.md D3583)",
        file: "src/db/alter/renamed.rs",
        original: "        comments.renamed_table(old, new);\n",
        replacement: "",
        integration: &[DROPS],
        unit: &[],
    },
    Mutation {
        name: "remarks-rename-column-lost",
        package: Package::Core,
        breaks: "a column renamed leaves its remark under the old name, where it is taken away (RULES.md D3583)",
        file: "src/db/alter/rename.rs",
        original: "        comments.renamed_column(qn, (column, to));\n",
        replacement: "",
        integration: &[DROPS],
        unit: &[],
    },
    Mutation {
        name: "remarks-image-unread",
        package: Package::Core,
        breaks: "an image's remarks are not read back, so a remark made before a checkpoint is lost (RULES.md D3582)",
        file: "src/db/image.rs",
        original: "snapshot.comments = crate::catalog::comments::comments(&mut r)?;",
        replacement: "snapshot.comments = { let _ = crate::catalog::comments::comments(&mut r)?; crate::catalog::Comments::default() };",
        integration: &[KEPT],
        unit: &["db::image::tests::an_image_keeps_its_tail_and_reads_each_earlier_shape"],
    },
    Mutation {
        name: "remarks-anyone-remarks",
        package: Package::Core,
        breaks: "a user who owns no schema of an object sets its remark (RULES.md D3584)",
        file: "src/db/comments.rs",
        original: "                if self.owns_schema(st, schema) {\n",
        replacement: "                if true || self.owns_schema(st, schema) {\n",
        integration: &[RIGHTS],
        unit: &[],
    },
    Mutation {
        name: "remarks-user-kept",
        package: Package::Core,
        breaks: "a user dropped leaves its remark, so a user made again of its name has it (RULES.md D3583)",
        file: "src/db/future/wide.rs",
        original: "        // [EXTENSION] RULES.md D3583 A user dropped takes its remark along.\n        self.prune_comments();\n",
        replacement: "",
        integration: &[DROPS],
        unit: &[],
    },
];
