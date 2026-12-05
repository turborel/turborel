//! The mutations of certificates that name roles, of the setting that
//! closes a cluster to certificates naming none, and of ranges kept in
//! stores apart: a role named taken for any, a request asked by a role
//! its table leaves out, a closed node that takes a certificate naming no
//! role or a compute node's naming no range, an open node that checks as
//! a closed one, a listener that takes a member's link of any role, a
//! closed hub over plain links, a node that starts as a role its own
//! certificate does not name, and stores that keep a range's objects in
//! the default store, list another store's strays, or share a location
//! or a range (RULES.md R-TEST-9, D3760, D3761, D3762).

use super::super::{Mutation, Package};

/// The unit tests of the roles a certificate names.
const ROLES: &str = "cluster::roles::tests::a_certificate_serves_as_the_roles_it_names";
/// The unit tests of each request's table.
const TABLE: &str = "cluster::roles::tests::each_request_is_asked_by_the_roles_of_its_table";
/// The unit tests of what a link takes by role and range.
const TAKES: &str = "cluster::roles::tests::a_link_takes_a_request_of_a_named_role_and_closed_a_bound_range";
/// The test of a closed cluster over its links.
const LINKS: &str = "cluster::tests::roled::a_closed_cluster_takes_each_request_of_the_roles_that_ask_it";
/// The test of a closed node's own certificate and plain links.
const OWN: &str = "cluster::tests::roled::a_closed_node_takes_no_plain_link_and_checks_its_own_certificate";
/// The unit tests of the stores' routing.
const APART: &str = "cluster::stores::tests::each_range_kept_apart_is_in_its_own_store_alone";
/// The unit tests of CLUSTER.RANGE_STORES read.
const SETS: &str = "cluster::stores::tests::range_stores_name_sets_each_in_a_store_of_its_own";

/// The mutations of roles, closed certificates and stores apart, in the
/// order they run.
pub const CERTIFICATE_ROLES: [Mutation; 13] = [
    Mutation {
        name: "roles-every-role",
        package: Package::Server,
        breaks: "a certificate naming roles serves as every role",
        file: "server/src/cluster/roles.rs",
        original: "            Roles::Named(roles) => roles.contains(&role),",
        replacement: "            Roles::Named(_) => true,",
        integration: &[],
        unit: &[ROLES, TABLE],
    },
    Mutation {
        name: "roles-floor-of-compute",
        package: Package::Server,
        breaks: "a compute node's certificate tells a group its floor",
        file: "server/src/cluster/roles.rs",
        original: "        Request::Floor { .. } => (\"FLOOR\", &[Pages]),",
        replacement: "        Request::Floor { .. } => (\"FLOOR\", &[Pages, Compute]),",
        integration: &[],
        unit: &[TABLE, LINKS],
    },
    Mutation {
        name: "roles-closed-unnamed",
        package: Package::Server,
        breaks: "a closed node takes a certificate naming no role",
        file: "server/src/cluster/roles.rs",
        original: "        if self.roles == Roles::Every {",
        replacement: "        if false && self.roles == Roles::Every {",
        integration: &[],
        unit: &[TAKES, LINKS],
    },
    Mutation {
        name: "roles-closed-unranged",
        package: Package::Server,
        breaks: "a closed node takes a compute node's certificate naming no range",
        file: "server/src/cluster/roles.rs",
        original: "        if self.bindings.peer == Binding::Every && by.iter().all(|r| r.acts_for_ranges()) {",
        replacement: "        if false && self.bindings.peer == Binding::Every && by.iter().all(|r| r.acts_for_ranges()) {",
        integration: &[],
        unit: &[TAKES, LINKS],
    },
    Mutation {
        name: "roles-open-closed",
        package: Package::Server,
        breaks: "an open node refuses a certificate naming no role or range as a closed one does",
        file: "server/src/cluster/roles.rs",
        original: "        if !self.closed {",
        replacement: "        if self.closed {",
        integration: &[],
        unit: &[TAKES],
    },
    Mutation {
        name: "roles-member-any",
        package: Package::Server,
        breaks: "a log node takes a member's link of a certificate of any role",
        file: "server/src/replication/net/hub.rs",
        original: "        if let Some(why) = admission.member(group) {",
        replacement: "        if let Some(why) = admission.member(group).filter(|_| false) {",
        integration: &[],
        unit: &[LINKS],
    },
    Mutation {
        name: "roles-plain-closed",
        package: Package::Server,
        breaks: "a closed hub takes plain links",
        file: "server/src/replication/net/hub.rs",
        original: "        if closed && security.is_none() {",
        replacement: "        if false && closed && security.is_none() {",
        integration: &[],
        unit: &[OWN],
    },
    Mutation {
        name: "roles-own-unnamed",
        package: Package::Server,
        breaks: "a node starts as a role its own certificate does not name",
        file: "server/src/cluster/roles.rs",
        original: "    if !roles.grants(role) {",
        replacement: "    if false && !roles.grants(role) {",
        integration: &[],
        unit: &[OWN],
    },
    Mutation {
        name: "stores-all-default",
        package: Package::Server,
        breaks: "a range kept apart has its objects in the default store",
        file: "server/src/cluster/stores.rs",
        original: "        self.spaces.iter().find(|(space, _)| inside(space)).map(|(_, index)| *index)",
        replacement: "        self.spaces.iter().find(|(space, _)| inside(space) && false).map(|(_, index)| *index)",
        integration: &[],
        unit: &[APART, "cluster::tests::apart::a_range_kept_apart_is_in_its_own_store_alone"],
    },
    Mutation {
        name: "stores-strays-listed",
        package: Package::Server,
        breaks: "a list of the stores names an object a store holds of a range it does not keep",
        file: "server/src/cluster/stores.rs",
        original: ".filter(|name| self.keeper(name) == keeper));",
        replacement: ".filter(|_| true));",
        integration: &[],
        unit: &[APART],
    },
    Mutation {
        name: "stores-location-shared",
        package: Package::Server,
        breaks: "two sets of ranges, or a set and CLUSTER.STORE, share one store",
        file: "server/src/cluster/stores.rs",
        original: "        if location == default.trim() || sets.iter().any(|(_, l)| l == location) {",
        replacement: "        if false {",
        integration: &[],
        unit: &[SETS],
    },
    Mutation {
        name: "stores-range-twice",
        package: Package::Server,
        breaks: "a range is named for two stores",
        file: "server/src/cluster/stores.rs",
        original: "            if named.contains(&range) || sets.iter().any(|(r, _)| r.contains(&range)) {",
        replacement: "            if false {",
        integration: &[],
        unit: &[SETS],
    },
    Mutation {
        name: "certificates-open-default",
        package: Package::Server,
        breaks: "a cluster takes certificates naming no role or range, and plain links, by default",
        file: "server/src/settings/cluster.rs",
        original: "            Value::Char(CLOSED.into()),",
        replacement: "            Value::Char(OPEN.into()),",
        integration: &["settings::appendix_c_lists_every_setting_as_declared"],
        unit: &[],
    },
];
