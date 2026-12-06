//! The mutations of node certificates bound to ranges and of restores into
//! a store cover a binding that allows every range, a link that takes the
//! asker's certificate for any range, a listener that answers a request
//! no certificate binds, a node that starts for ranges its certificate
//! does not bind, a range not bound refused as the connection's failure, a
//! space being restored that any opener claims, a restore cut short that
//! the next restore does not begin anew, a restore into a store staged and
//! renamed as into a directory, and the program's restore that takes no
//! store from its settings (RULES.md R-TEST-9, D3590, D3591, D3720).

use super::super::{Mutation, Package};

/// The tests of certificates bound to ranges over a cluster's links.
const CERTIFIED: &str = "cluster::tests::certified::a_certificate_bound_to_ranges_is_refused_every_other";

/// The mutations of bound certificates and restores into a store, in the
/// order they run.
pub const BOUND_RESTORES: [Mutation; 9] = [
    Mutation {
        name: "bound-every-range",
        package: Package::Server,
        breaks: "a certificate naming ranges binds its holder to every range",
        file: "server/src/cluster/bound.rs",
        original: "            Binding::Ranges(ranges) => ranges.contains(&range),",
        replacement: "            Binding::Ranges(_) => true,",
        integration: &[],
        unit: &["cluster::bound::tests::a_certificate_binds_the_ranges_it_names", CERTIFIED],
    },
    Mutation {
        name: "bound-asker-unchecked",
        package: Package::Server,
        breaks: "a link takes the asker's certificate for any range, so a compute node bound to one claims another",
        file: "server/src/cluster/bound.rs",
        original: "        if !self.peer.allows(range) {",
        replacement: "        if false && !self.peer.allows(range) {",
        integration: &[],
        unit: &["cluster::bound::tests::a_link_refuses_a_range_either_end_does_not_bind", CERTIFIED],
    },
    Mutation {
        name: "bound-listener-answers",
        package: Package::Server,
        breaks: "a log node answers a request of a range a certificate at either end does not bind",
        file: "server/src/replication/net/hub.rs",
        original: "        if let Some(why) = request.groups().into_iter().find_map(|group| bindings.refused(group)) {",
        replacement: "        if let Some(why) = request.groups().into_iter().find_map(|group| bindings.refused(group)).filter(|_| false) {",
        integration: &[],
        unit: &[CERTIFIED],
    },
    Mutation {
        name: "bound-own-unchecked",
        package: Package::Server,
        breaks: "a page or compute node starts for ranges its own certificate does not bind",
        file: "server/src/cluster/bound.rs",
        original: "    let Some(own) = own_certificate(db)? else { return Ok(()) };",
        replacement: "    let Some(own) = own_certificate(db)?.filter(|_| false) else { return Ok(()) };",
        integration: &[],
        unit: &["cluster::tests::certified::a_node_whose_certificate_does_not_bind_its_ranges_refuses_to_start"],
    },
    Mutation {
        name: "bound-refused-connection",
        package: Package::Server,
        breaks: "a range not bound is refused with SQLCODE -919, so a client drops a connection the server keeps",
        file: "server/src/cluster/bound.rs",
        original: "    SqlError::new(Code::Privilege, format!(\"[EXTENSION] RULES.md D3590: {why}\"))",
        replacement: "    SqlError::new(Code::Connection, format!(\"[EXTENSION] RULES.md D3590: {why}\"))",
        integration: &["ending::a_statement_refused_a_range_not_bound_keeps_its_connection"],
        unit: &["cluster::bound::tests::a_range_not_bound_is_the_statements_refusal", CERTIFIED],
    },
    Mutation {
        name: "restoring-space-opened",
        package: Package::Core,
        breaks: "a space a restore marked is claimed by any opener, so a restore cut short is served",
        file: "src/disk/store/restoring.rs",
        original: "    let own = lock(&shared.restoring)?.contains(dir);",
        replacement: "    let own = lock(&shared.restoring)?.contains(dir) || true;",
        integration: &[],
        unit: &["disk::store::restoring::tests::a_space_being_restored_is_refused_to_other_openers"],
    },
    Mutation {
        name: "restoring-left-kept",
        package: Package::Core,
        breaks: "a restore cut short is not removed by the next, which is refused as a database there",
        file: "src/disk/store/restoring.rs",
        original: "        if restoring || dropping {",
        replacement: "        if dropping {",
        integration: &[],
        unit: &["disk::store::restoring::tests::a_restore_cut_short_is_begun_anew_and_a_database_is_kept"],
    },
    Mutation {
        name: "restore-store-staged",
        package: Package::Core,
        breaks: "a restore into a store stages and renames as into a directory, and fails at its first file",
        file: "src/db/backup/restore.rs",
        original: "        if let Some(versions) = fs.versions() {",
        replacement: "        if let Some(versions) = fs.versions().filter(|_| false) {",
        integration: &[
            "store::restores::a_backup_is_restored_into_a_store",
            "store::restores::a_restore_into_a_store_that_fails_leaves_nothing",
        ],
        unit: &[],
    },
    Mutation {
        name: "restore-program-no-store",
        package: Package::Turboreld,
        breaks: "turboreld --restore takes no STORAGE.STORE of --set, so it restores into a directory",
        file: "turboreld/src/backup.rs",
        original: "            store_settings(&db, config)?;",
        replacement: "            let _unused = store_settings;",
        integration: &["backup::the_program_restores_into_a_store"],
        unit: &[],
    },
];
