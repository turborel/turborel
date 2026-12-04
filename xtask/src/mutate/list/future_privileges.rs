//! The mutations of privileges on a schema's future objects (RULES.md
//! R-TEST-9, D3030 to D3038): the owner holding none to grant, a grant
//! standing with no owner under it, a table created taking none, a
//! grantor's holding passed over, a RESTRICT revoke abandoning them, and
//! an image's tail left unread.

use super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of future privileges.
pub const FUTURE_PRIVILEGES: [Mutation; 6] = [
    Mutation {
        name: "future-owner-holds-none",
        package: Package::Core,
        breaks: "the schema's owner holds no privilege on its future objects, so it grants none",
        file: "src/db/future/wide.rs",
        original: "        SchemaScope::Schema(s) => who.includes(owner_of(catalog, s)),",
        replacement: "        SchemaScope::Schema(_) => false,",
        integration: &["roles::future::objects_created_later_take_the_privileges"],
        unit: &["db::future::wide::tests::who_grants_of_its_own_right_and_what_a_scope_takes"],
    },
    Mutation {
        name: "future-standing-unrooted",
        package: Package::Core,
        breaks: "a grant on future objects stands only by another, so the owner's falls and every one with it",
        file: "src/db/future/apply.rs",
        original: "    if rooted(catalog, owner, who, &g.scope) {",
        replacement: "    if false && rooted(catalog, owner, who, &g.scope) {",
        integration: &["roles::future::the_grants_are_shown_and_go_with_their_role_and_schema"],
        unit: &["db::future::apply::tests::grants_stand_from_the_owner_up"],
    },
    Mutation {
        name: "future-table-ungranted",
        package: Package::Core,
        breaks: "a table created takes no privilege on its schema's future tables",
        file: "src/db/definitions.rs",
        original: ".and_then(|()| self.grant_future_on(SchemaObjects::Tables, &qualify(&t.name, schema)));",
        replacement: ";",
        integration: &["roles::future::objects_created_later_take_the_privileges", "roles::future::future_privileges_hold_after_recovery"],
        unit: &[],
    },
    Mutation {
        name: "future-grantor-unheld",
        package: Package::Core,
        breaks: "a future privilege is granted on an object before its grantor holds it, so a chain grants nothing",
        file: "src/db/future/apply.rs",
        original: ".partition(|g| self.holds_grantably(g, name));",
        replacement: ".partition(|g| true || self.holds_grantably(g, name));",
        integration: &["roles::future::a_grantee_grants_once_its_own_grant_is_made"],
        unit: &[],
    },
    Mutation {
        name: "future-restrict-abandons",
        package: Package::Core,
        breaks: "REVOKE ON FUTURE with RESTRICT abandons the grants made by the option it takes",
        file: "src/db/future.rs",
        original: "            && r.behavior == DropBehavior::Restrict",
        replacement: "            && r.behavior != r.behavior",
        integration: &["roles::future::a_revoke_stops_future_objects_and_leaves_the_rest"],
        unit: &[],
    },
    Mutation {
        name: "future-image-unread",
        package: Package::Core,
        breaks: "an image's future privileges are not read back",
        file: "src/db/image.rs",
        original: "        snapshot.future = crate::catalog::future::future_grants(&mut r)?;",
        replacement: "        crate::catalog::future::future_grants(&mut r)?;",
        integration: &["roles::future::future_privileges_hold_after_recovery"],
        unit: &["db::image::tests::an_image_keeps_its_tail_and_reads_each_earlier_shape"],
    },
];
