//! The mutations of privileges on the future objects of many schemas
//! (RULES.md R-TEST-9, D3250 to D3258): the database's owner granting
//! none, a schema's own tables taking none, the schemas of one owner taken
//! as every schema, an object taking a grant from one that holds nothing
//! on it, a new owner left without the grants, the second list of an image
//! left unread, a user dropped under its grants, and the scope not shown.

use super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of the future
/// privileges of many schemas.
pub const WIDE_FUTURE: [Mutation; 8] = [
    Mutation {
        name: "wide-owner-grants-none",
        package: Package::Core,
        breaks: "the database's owner holds no privilege on every schema's future objects, so it grants none",
        file: "src/db/future/wide.rs",
        original: "        SchemaScope::All => database,",
        replacement: "        SchemaScope::All => false,",
        integration: &["roles::wide_future::every_schemas_future_objects_are_granted_in_schemas_made_later"],
        unit: &["db::future::wide::tests::who_grants_of_its_own_right_and_what_a_scope_takes"],
    },
    Mutation {
        name: "wide-schema-elements-ungranted",
        package: Package::Core,
        breaks: "a table of a schema's own definition takes no privilege of every schema's future tables",
        file: "src/db/schema.rs",
        original: "        self.refresh_sys_graphs().and_then(|()| self.schema_takes_future(&s))?;",
        replacement: "        self.refresh_sys_graphs()?;",
        integration: &["roles::wide_future::every_schemas_future_objects_are_granted_in_schemas_made_later"],
        unit: &[],
    },
    Mutation {
        name: "wide-owned-by-every-schema",
        package: Package::Core,
        breaks: "the schemas one identifier owns are taken as every schema",
        file: "src/db/future/wide.rs",
        original: "        SchemaScope::OwnedBy(u) => owner_of(catalog, schema) == u,",
        replacement: "        SchemaScope::OwnedBy(_) => true,",
        integration: &["roles::wide_future::the_schemas_one_owns_take_its_grants_those_made_later_too"],
        unit: &["db::future::wide::tests::who_grants_of_its_own_right_and_what_a_scope_takes"],
    },
    Mutation {
        name: "wide-taken-from-grantor",
        package: Package::Core,
        breaks: "an object takes the owner's grant of every schema from the owner, who holds nothing on it, so it takes none",
        file: "src/db/future/wide.rs",
        original: "    if wide && rooted(catalog, owner, crate::catalog::sole(catalog, &g.grantor), &g.scope) {",
        replacement: "    if false && rooted(catalog, owner, crate::catalog::sole(catalog, &g.grantor), &g.scope) {",
        integration: &["roles::wide_future::every_schemas_future_objects_are_granted_in_schemas_made_later"],
        unit: &["db::future::wide::tests::an_object_takes_a_wide_grant_from_its_owner"],
    },
    Mutation {
        name: "wide-owner-not-passed",
        package: Package::Core,
        breaks: "a new owner of the database does not take the former owner's grants of every schema, so they grant nothing",
        file: "src/db/future/wide.rs",
        original: "        let Some(old) = old.filter(|o| *o != new) else { return };",
        replacement: "        let Some(old) = old.filter(|_| false) else { return };",
        integration: &["roles::wide_future::a_new_owner_keeps_the_grants_and_the_rest_settles"],
        unit: &[],
    },
    Mutation {
        name: "wide-image-unread",
        package: Package::Core,
        breaks: "an image's privileges of many schemas are not read back",
        file: "src/catalog/future.rs",
        original: "    if !r.at_end() {",
        replacement: "    if false && !r.at_end() {",
        integration: &["roles::wide_future::every_schemas_grants_hold_after_recovery"],
        unit: &[
            "catalog::future::tests::wide_future_privileges_read_back_as_written",
            "db::image::tests::every_cut_of_an_images_future_privileges_reads_whole_or_is_refused",
        ],
    },
    Mutation {
        name: "wide-user-dropped",
        package: Package::Core,
        breaks: "a user is dropped while its schemas' future objects are granted on",
        file: "src/db/users.rs",
        original: "        if act == Act::Drop && self.catalog.future_grants().iter().any(|g| g.scope == owned) {",
        replacement: "        if false && self.catalog.future_grants().iter().any(|g| g.scope == owned) {",
        integration: &["roles::wide_future::a_new_owner_keeps_the_grants_and_the_rest_settles"],
        unit: &[],
    },
    Mutation {
        name: "wide-scope-unshown",
        package: Package::Core,
        breaks: "FUTURE_PRIVILEGES shows a grant of every schema as one of a schema",
        file: "src/system/definition/future.rs",
        original: "        SchemaScope::All => (\"ALL SCHEMAS\", Value::Null, Value::Null),",
        replacement: "        SchemaScope::All => (\"SCHEMA\", Value::Null, Value::Null),",
        integration: &["roles::wide_future::every_schemas_future_objects_are_granted_in_schemas_made_later"],
        unit: &[],
    },
];
