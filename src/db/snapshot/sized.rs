//! \[DESIGN\] (RULES.md D30) A snapshot's sizes checked once before its
//! image is encoded, so `Snapshot::put` and the catalog's codec stay
//! infallible. Each list it writes, of its own and of the catalog's
//! roles, spatial definitions, embeddings and extensions, is counted in a
//! `u32`, and a setting's value is written by the value codec.
//!
//! A descriptor's own lists, of a table's columns and constraints, a
//! grant list, a routine's parameters, and the rest, are not checked here.
//! Each entry of one is made by a statement, and a list of more than a
//! `u32` counts would hold billions of descriptors in memory before an
//! image could be made of it.

use super::Snapshot;
use crate::bytes::fits;
use crate::error::Result;
use crate::value::codec::sized;

impl Snapshot {
    /// Checks that each list it writes is of a count a stored `u32` holds,
    /// and each setting's value as `codec::sized` checks a row.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if one is past `u32::MAX`.
    pub(in crate::db) fn sized(&self) -> Result<()> {
        let catalog = [
            self.schemas.len(),
            self.domains.len(),
            self.collations.len(),
            self.collation_versions.len(),
            self.assertions.len(),
            self.tables.len(),
            self.views.len(),
            self.indexes.len(),
            self.privileges.len(),
            self.sequences.len(),
            self.user_types.len(),
            self.settings.len(),
            self.users.len(),
            self.sign_ins.len(),
            self.counters.len(),
            self.triggers.len(),
            self.routines.len(),
            self.creators.len(),
            self.user_limits.len(),
            self.default_roles.len(),
            self.future.len(),
            self.cutoffs.len(),
            self.protected.len(),
            self.comments.len(),
            self.modules.len(),
            self.structured_types.len(),
            self.casts.len(),
            self.orderings.len(),
            self.transforms.len(),
            self.graphs.len(),
            self.graph_types.len(),
            self.gql_graphs.len(),
            self.xml_schemas.len(),
            self.xquery_modules.len(),
        ];
        let shared = [
            self.roles.names.len(),
            self.roles.authorizations.len(),
            self.spatial.systems().len(),
            self.spatial.columns().len(),
            self.spatial.lrms().len(),
            self.spatial.lr_columns().len(),
            self.embeddings.models.len(),
            self.embeddings.pipelines.len(),
            self.extensions.len(),
            self.statement_logs.0.len(),
            self.statement_logs.1.len(),
        ];
        catalog.into_iter().chain(shared).try_for_each(|n| fits(n, "a snapshot's list"))?;
        self.settings.iter().try_for_each(|(_, v)| sized(std::slice::from_ref(v)))
    }
}
