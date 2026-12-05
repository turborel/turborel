//! \[EXTENSION\] RULES.md D3250 The schemas a privilege on future objects
//! takes, one, every one, or every one an identifier owns, and who grants
//! it of its own right.
//!
//! The owner of a schema grants on its future objects (RULES.md D3032).
//! The database's owner grants on the future objects of every schema and
//! of the schemas any identifier owns, and that identifier grants on those
//! of its own schemas, whenever each is created (RULES.md D3251). An object
//! created takes a privilege of every schema whose grantor is one of those
//! as granted by its own owner, the owner of its schema, who holds each
//! privilege on it grantably (RULES.md D3252).

use std::sync::Arc;

use super::super::State;
use crate::ast::SchemaScope;
use crate::catalog::{Catalog, FutureGrant, Who, owner_of};
use crate::db::users::UserMade;

/// Whether `scope` takes the objects of the schema `schema`. Of the schemas
/// an identifier owns, it is the owner as the object is created that
/// counts (RULES.md D3252).
pub(in crate::db) fn takes(catalog: &dyn Catalog, scope: &SchemaScope, schema: &str) -> bool {
    match scope {
        SchemaScope::Schema(s) => s == schema,
        SchemaScope::All => true,
        SchemaScope::OwnedBy(u) => owner_of(catalog, schema) == u,
    }
}

/// \[EXTENSION\] RULES.md D3032, D3251 Whether `who` grants on the future
/// objects of `scope` of its own right, the database's owner being
/// `owner`. The owner of the schema does for one schema. The database's
/// owner does for every schema and for the schemas any identifier owns,
/// and so does that identifier for its own.
pub(in crate::db) fn rooted(catalog: &dyn Catalog, owner: Option<&str>, who: Who<'_>, scope: &SchemaScope) -> bool {
    let database = owner.is_some_and(|o| who.includes(o));
    match scope {
        SchemaScope::Schema(s) => who.includes(owner_of(catalog, s)),
        SchemaScope::All => database,
        SchemaScope::OwnedBy(u) => database || who.includes(u),
    }
}

/// `g`'s privilege as an object of the schema `schema` takes it, the
/// database's owner being `owner`. One of many schemas whose grantor
/// grants of its own right is granted by the owner of `schema`, who owns
/// the object (RULES.md D3252); any other by its grantor.
pub(in crate::db) fn as_taken(catalog: &dyn Catalog, owner: Option<&str>, g: &FutureGrant, schema: &str) -> FutureGrant {
    let wide = g.scope.schema().is_none();
    if wide && rooted(catalog, owner, crate::catalog::sole(catalog, &g.grantor), &g.scope) {
        return FutureGrant { grantor: owner_of(catalog, schema).to_owned(), ..g.clone() };
    }
    g.clone()
}

/// \[EXTENSION\] RULES.md D3254 `grants` with those of many schemas that
/// `old` made as the database's owner made by `new`, its owner now, so
/// they stand as before. One that `old` made of its own schemas stays its
/// own. Two then alike are one, grantable if either was.
fn passed(grants: &[FutureGrant], old: &str, new: &str) -> Vec<FutureGrant> {
    let mut all: Vec<FutureGrant> = Vec::new();
    for g in grants {
        let own = g.scope == SchemaScope::OwnedBy(old.to_owned());
        let mut g = g.clone();
        if g.scope.schema().is_none() && !own && g.grantor == old {
            new.clone_into(&mut g.grantor);
        }
        let like = |h: &&mut FutureGrant| h.grantor == g.grantor && h.grantee == g.grantee && h.scope == g.scope && h.kind == g.kind;
        match all.iter_mut().find(|h| like(h) && h.action == g.action) {
            Some(h) => h.grantable |= g.grantable,
            None => all.push(g),
        }
    }
    all
}

impl State {
    /// \[EXTENSION\] RULES.md D3254 Passes the privileges on many schemas'
    /// future objects that `old`, the database's owner before, made as
    /// owner to `new`, its owner now.
    pub(in crate::db) fn pass_future(&mut self, old: Option<&str>, new: &str) {
        let Some(old) = old.filter(|o| *o != new) else { return };
        let all = passed(self.catalog.future_grants(), old, new);
        if all.as_slice() == self.catalog.future_grants() {
            return;
        }
        let mut catalog = self.catalog.duplicate();
        catalog.set_future_grants(all);
        self.catalog = Arc::from(catalog);
    }

    /// The user `name` set, created or dropped as a log record says, with
    /// the privileges on many schemas' future objects its owner made passed
    /// to it if it is the owner now (`pass_future`, RULES.md D3254).
    pub(in crate::db) fn user_replayed(&mut self, name: &str, verifier: Option<Vec<u8>>, made: &UserMade) {
        let before = self.users.owner().map(str::to_owned);
        self.users.replay_created(name, verifier, made);
        if self.users.owner() == Some(name) {
            self.pass_future(before.as_deref(), name);
        }
        // [EXTENSION] RULES.md D3583 A user dropped takes its remark along.
        self.prune_comments();
    }

    /// `name` made the owner as a log record says, with the privileges on
    /// many schemas' future objects the owner before made passed to it
    /// (RULES.md D3254).
    pub(in crate::db) fn owner_replayed(&mut self, name: &str) {
        let before = self.users.owner().map(str::to_owned);
        self.users.replay_owner(name);
        self.pass_future(before.as_deref(), name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::SchemaObjects;
    use crate::catalog::{FutureAction, MemoryCatalog, sole};

    /// SELECT on the future tables of `scope`, by `grantor` to R.
    fn grant(grantor: &str, scope: SchemaScope, grantable: bool) -> FutureGrant {
        let (kind, action) = (SchemaObjects::Tables, FutureAction::Select);
        FutureGrant { grantor: grantor.into(), grantee: Some("R".into()), scope, kind, action, grantable }
    }

    /// Verifies: [EXTENSION] RULES.md D3251, D3252. MC/DC of `rooted` and
    /// `takes`. The owner of a schema grants on its future objects, the
    /// database's owner on every schema's and on those an identifier owns,
    /// and that identifier on its own, and no one else. A scope of the
    /// schemas U owns takes U's schemas alone, and every schema's takes
    /// each.
    #[test]
    fn who_grants_of_its_own_right_and_what_a_scope_takes() {
        let mut catalog = MemoryCatalog::default();
        catalog.create_schema("S", "U", Vec::new());
        catalog.create_schema("T", "V", Vec::new());
        let who = |a: &'static str| sole(&catalog, a);
        let (one, all, owned) = (SchemaScope::Schema("S".into()), SchemaScope::All, SchemaScope::OwnedBy("U".into()));
        assert!(rooted(&catalog, Some("O"), who("U"), &one) && !rooted(&catalog, Some("O"), who("O"), &one));
        assert!(rooted(&catalog, Some("O"), who("O"), &all) && !rooted(&catalog, Some("O"), who("U"), &all));
        assert!(!rooted(&catalog, None, who("O"), &all), "no owner");
        assert!(rooted(&catalog, Some("O"), who("O"), &owned) && rooted(&catalog, Some("O"), who("U"), &owned));
        assert!(!rooted(&catalog, Some("O"), who("V"), &owned));
        assert!(takes(&catalog, &one, "S") && !takes(&catalog, &one, "T"));
        assert!(takes(&catalog, &all, "T") && takes(&catalog, &owned, "S") && !takes(&catalog, &owned, "T"));
    }

    /// Verifies: [EXTENSION] RULES.md D3252. An object of schema S takes a
    /// grant of every schema by the database's owner as granted by S's
    /// owner, and one by a grantee as granted by that grantee.
    #[test]
    fn an_object_takes_a_wide_grant_from_its_owner() {
        let mut catalog = MemoryCatalog::default();
        catalog.create_schema("S", "U", Vec::new());
        assert_eq!(as_taken(&catalog, Some("O"), &grant("O", SchemaScope::All, true), "S").grantor, "U");
        assert_eq!(as_taken(&catalog, Some("O"), &grant("R", SchemaScope::All, true), "S").grantor, "R");
        assert_eq!(as_taken(&catalog, Some("O"), &grant("O", SchemaScope::Schema("S".into()), true), "S").grantor, "O");
    }

    /// Verifies: [EXTENSION] RULES.md D3254. The grants of many schemas the
    /// former owner made pass to the new one, merged with its own alike,
    /// grantable if either was. One of one schema, and one of the former
    /// owner's own schemas, stay its own.
    #[test]
    fn the_wide_grants_pass_to_a_new_owner() {
        let grants = [
            grant("O", SchemaScope::All, false),
            grant("P", SchemaScope::All, true),
            grant("O", SchemaScope::Schema("O".into()), false),
            grant("O", SchemaScope::OwnedBy("O".into()), false),
            grant("O", SchemaScope::OwnedBy("U".into()), false),
        ];
        let after = passed(&grants, "O", "P");
        let shown: Vec<(&str, bool)> = after.iter().map(|g| (g.grantor.as_str(), g.grantable)).collect();
        assert_eq!(shown, [("P", true), ("O", false), ("O", false), ("P", false)]);
    }
}
