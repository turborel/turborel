//! The mutations of the programs' icons (RULES.md R-TEST-9, D1601,
//! D1602) cover the object file's relocations and its `@feat.00`, the
//! resource tree's directories and alignment, the group icon's ids and
//! lengths, the reading of a program's tree, and the build script's
//! choice of target.

use super::super::{Mutation, Package};

/// The object file.
const COFF: &str = "icon/src/coff.rs";
/// The resource tree.
const TREE: &str = "icon/src/tree.rs";
/// The icon file and the group icon.
const ICO: &str = "icon/src/ico.rs";
/// The unit test of a program linked with the object.
const LINKED: &str = "pe::tests::a_linked_program_shows_its_icon";
/// The unit test of each program's icon, linked for each machine.
const EVERY: &str = "embed::tests::every_program_has_its_icon";

/// Mechanisms of the icons whose removal must fail their tests.
pub const ICONS: [Mutation; 8] = [
    Mutation {
        name: "icon-relocation-untyped",
        package: Package::Icon,
        breaks: "each data entry's offset is relocated to an address relative to the image, of the machine's type (RULES.md D1601)",
        file: COFF,
        original: "        put16(&mut out, machine.image_relative());",
        replacement: "        put16(&mut out, 0);",
        integration: &[],
        unit: &["coff::tests::the_object_relocates_each_data_entry", LINKED, EVERY],
    },
    Mutation {
        name: "icon-x86-unfit-for-safeseh",
        package: Package::Icon,
        breaks: "an x86 object says by `@feat.00` that it is fit for `/SAFESEH`, which rustc links x86 programs with (RULES.md D1601)",
        file: COFF,
        original: "    let features = machine == Machine::X86;",
        replacement: "    let features = false;",
        integration: &[],
        unit: &["coff::tests::an_x86_object_is_fit_for_safeseh"],
    },
    Mutation {
        name: "icon-types-lead-to-data",
        package: Package::Icon,
        breaks: "the directory of types leads to directories, marked by the offset's top bit (RULES.md D1601)",
        file: TREE,
        original: "    write_directory(&mut out, &types, SUBDIRECTORY)?;",
        replacement: "    write_directory(&mut out, &types, 0)?;",
        integration: &[],
        unit: &["tree::tests::the_tree_leads_from_each_type_to_each_resource", LINKED, EVERY],
    },
    Mutation {
        name: "icon-data-unaligned",
        package: Package::Icon,
        breaks: "each resource's bytes start at a multiple of 8, where its data entry says (RULES.md D1601)",
        file: TREE,
        original: "            at = bytes::align(at, DATA_ALIGNMENT)?;",
        replacement: "            at = bytes::align(at, 1)?;",
        integration: &[],
        unit: &["tree::tests::the_tree_leads_from_each_type_to_each_resource", LINKED, EVERY],
    },
    Mutation {
        name: "icon-group-ids-one",
        package: Package::Icon,
        breaks: "the group icon names its images 1 to n, each image by its own id (RULES.md D1601)",
        file: ICO,
        original: "            put16(&mut out, image_id(n)?);",
        replacement: "            put16(&mut out, 1);",
        integration: &[],
        unit: &["ico::tests::a_group_describes_its_icon", LINKED, EVERY],
    },
    Mutation {
        name: "icon-group-length-unchecked",
        package: Package::Icon,
        breaks: "an image read back must be the length its group icon gives it (RULES.md D1602)",
        file: ICO,
        original: "            if data.len() != size {",
        replacement: "            if false {",
        integration: &[],
        unit: &["ico::tests::a_group_describes_its_icon"],
    },
    Mutation {
        name: "icon-any-resource-taken",
        package: Package::Icon,
        breaks: "a resource is found by its number, never another's (RULES.md D1602)",
        file: "icon/src/pe.rs",
        original: "            Pick::Id(id) => name & NAMED == 0 && name == u32::from(id),",
        replacement: "            Pick::Id(_) => true,",
        integration: &[],
        unit: &[LINKED, "pe::tests::a_program_must_hold_its_group_and_every_image", EVERY],
    },
    Mutation {
        name: "icon-built-everywhere",
        package: Package::Icon,
        breaks: "a build script links the icon for a Windows target alone (RULES.md D1601)",
        file: "icon/src/embed.rs",
        original: "    if target.os != WINDOWS {",
        replacement: "    if target.os == WINDOWS {",
        integration: &[],
        unit: &["embed::tests::a_windows_build_links_the_icon", "embed::tests::other_builds_link_nothing"],
    },
];
