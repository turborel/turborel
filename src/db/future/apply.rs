//! \[EXTENSION\] RULES.md D3033 The privileges an object created in a
//! schema takes from those on the schema's future objects of its kind, and
//! RULES.md D3034 which of those privileges stand.
//!
//! A table, view or sequence generator created is granted, in the statement
//! that creates it, each privilege on its schema's future objects of its
//! kind whose grantor holds it on the object with grant option, by a GRANT
//! of that grantor naming it. The schema's owner owns the object, so it
//! holds each privilege of a base table and of a sequence generator, and
//! of a view those its tables give it [X3.135-1986 §6.6 SR3b i]. A grantee
//! the owner made able to grant them grants them in turn once its own are
//! granted, so the grants are made in rounds, each of those whose grantor
//! then holds them, until a round grants none.

use std::sync::Arc;

use super::super::State;
use crate::ast::{Action, PrivilegeDefinition, PrivilegeObject, SchemaObjects, TableName};
use crate::catalog::{Catalog, FutureAction, FutureGrant, QualifiedName, TemporaryKind, applicable, owner_of, sole};
use crate::error::Result;

/// The privileges ready to grant, one group for each grantor, grantee and
/// grant option, in the order each first appears.
type Groups = Vec<((String, Option<String>, bool), Vec<FutureAction>)>;

/// \[EXTENSION\] RULES.md D3034 Which of `grants`, the privileges on
/// schemas' future objects, stand. One stands if its grantor owns its
/// schema, or holds the privilege grantably by one that stands. What stands
/// is a fixed point found from the owners' up, so grants that grant each
/// other in a cycle fall together, as privileges on a table do (`db/revoke.rs`).
pub(in crate::db) fn standing(catalog: &dyn Catalog, grants: &[FutureGrant]) -> Vec<bool> {
    let mut stands = vec![false; grants.len()];
    loop {
        let next: Vec<bool> = grants.iter().zip(&stands).map(|(g, s)| *s || supported(catalog, grants, &stands, g)).collect();
        if next == stands {
            return stands;
        }
        stands = next;
    }
}

/// Whether `g` is supported, its grantor the owner of its schema or a
/// grantee, grantably, of one of `grants` that `stands`.
fn supported(catalog: &dyn Catalog, grants: &[FutureGrant], stands: &[bool], g: &FutureGrant) -> bool {
    let who = sole(catalog, &g.grantor);
    if who.includes(owner_of(catalog, &g.schema)) {
        return true;
    }
    grants.iter().zip(stands).any(|(h, s)| *s && h.grantable && super::same_privilege(h, g) && who.holds(h.grantee.as_deref()))
}

/// The `<action>` of `action`, on every column.
const fn action_of(action: FutureAction) -> Action {
    match action {
        FutureAction::Select => Action::Select,
        FutureAction::Insert => Action::Insert(None),
        FutureAction::Update => Action::Update(None),
        FutureAction::Delete => Action::Delete,
        FutureAction::References => Action::References(None),
        FutureAction::Trigger => Action::Trigger,
        FutureAction::Usage => Action::Usage,
    }
}

/// `ready`, grouped by grantor, grantee and grant option.
fn grouped(ready: Vec<FutureGrant>) -> Groups {
    let mut groups: Groups = Vec::new();
    for g in ready {
        let key = (g.grantor, g.grantee, g.grantable);
        match groups.iter().position(|(k, _)| *k == key).and_then(|at| groups.get_mut(at)) {
            Some((_, actions)) => actions.push(g.action),
            None => groups.push((key, vec![g.action])),
        }
    }
    groups
}

impl State {
    /// \[EXTENSION\] RULES.md D3033 Grants the object `name` of `kind`, just
    /// created, the privileges on its schema's future objects of its kind
    /// whose grantors hold them on it grantably, in rounds until none is
    /// granted. A temporary table takes ALL PRIVILEGES of a grantor, grantee
    /// and grant option that grant every privilege of a table, and nothing
    /// else [ISO/IEC 9075:1992 §10.3 SR2]. A declared local temporary table
    /// takes none \[SR1\].
    ///
    /// # Errors
    ///
    /// Those of a GRANT of the object, which a grantor that holds what it
    /// grants does not meet.
    pub(in crate::db) fn grant_future_on(&mut self, kind: SchemaObjects, name: &QualifiedName) -> Result<()> {
        let of = |g: &&FutureGrant| g.schema == name.auth && g.kind == kind;
        let mut pending: Vec<FutureGrant> = self.catalog.future_grants().iter().filter(of).cloned().collect();
        let temporary = self.catalog.table(name).and_then(|t| t.temporary);
        if pending.is_empty() || temporary.is_some_and(|t| t.kind == TemporaryKind::Declared) {
            return Ok(());
        }
        loop {
            let (ready, rest): (Vec<FutureGrant>, Vec<FutureGrant>) = pending.into_iter().partition(|g| self.holds_grantably(g, name));
            if ready.is_empty() {
                return Ok(());
            }
            for ((grantor, grantee, grant_option), actions) in grouped(ready) {
                let every = FutureAction::of(kind).iter().all(|a| actions.contains(a));
                if temporary.is_some() && !every {
                    continue;
                }
                let actions = temporary.is_none().then(|| actions.into_iter().map(action_of).collect());
                let object = if kind == SchemaObjects::Sequences { PrivilegeObject::Sequence } else { PrivilegeObject::Table };
                let table = TableName { auth: Some(name.auth.clone()), ident: name.ident.clone(), at: 0 };
                let p = PrivilegeDefinition {
                    actions,
                    table,
                    object,
                    parameters: None,
                    grantees: vec![grantee],
                    grant_option,
                    hierarchy_option: false,
                    grantor: None,
                    methods: Vec::new(),
                    udt: None,
                };
                self.grant(&grantor, &name.auth, &p)?;
            }
            pending = rest;
        }
    }

    /// Whether the grantor of `g` holds its privilege on the object `name`
    /// grantably, on some column of it at least for INSERT, UPDATE and
    /// REFERENCES, whose grant gives what it holds.
    fn holds_grantably(&self, g: &FutureGrant, name: &QualifiedName) -> bool {
        let who = sole(&*self.catalog, &g.grantor);
        if g.kind == SchemaObjects::Sequences {
            let owner = owner_of(&*self.catalog, &name.auth);
            return g.action == FutureAction::Usage && self.catalog.sequence(name).is_some_and(|s| s.usage_of(who, owner).1);
        }
        let (_, grantable) = applicable(&*self.catalog, who, name);
        match g.action {
            FutureAction::Select => grantable.select,
            FutureAction::Insert => !grantable.insert.is_empty(),
            FutureAction::Update => !grantable.update.is_empty(),
            FutureAction::Delete => grantable.delete,
            FutureAction::References => !grantable.references.is_empty(),
            FutureAction::Trigger => grantable.trigger,
            FutureAction::Usage => false,
        }
    }

    /// \[EXTENSION\] RULES.md D3034 Takes away each privilege on schemas'
    /// future objects that no longer stands, as a change of role
    /// authorizations leaves them (`db/roles/settle.rs`). Says whether any
    /// went.
    pub(in crate::db) fn settle_future(&mut self) -> bool {
        let all = self.catalog.future_grants().to_vec();
        let stands = standing(&*self.catalog, &all);
        if stands.iter().all(|s| *s) {
            return false;
        }
        let mut catalog = self.catalog.duplicate();
        catalog.set_future_grants(all.into_iter().zip(stands).filter(|(_, s)| *s).map(|(g, _)| g).collect());
        self.catalog = Arc::from(catalog);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::MemoryCatalog;

    /// SELECT on schema S's future tables, granted by `grantor` to
    /// `grantee`, grantably if `grantable`.
    fn grant(grantor: &str, grantee: &str, grantable: bool) -> FutureGrant {
        FutureGrant {
            grantor: grantor.into(),
            grantee: Some(grantee.into()),
            schema: "S".into(),
            kind: SchemaObjects::Tables,
            action: FutureAction::Select,
            grantable,
        }
    }

    /// Verifies: [EXTENSION] RULES.md D3034. A grant stands if its grantor
    /// owns the schema, or holds the privilege grantably by one standing.
    /// MC/DC of `supported`. The owner's stands on the first condition
    /// alone. B's stands by the owner's grant, grantable, of the same
    /// privilege to B; C's falls as B's grant to C is not grantable; D's
    /// falls as the grant to it is of another privilege. E's and F's grant
    /// each other, grantably, and fall together, as no owner's grant is
    /// under them.
    #[test]
    fn grants_stand_from_the_owner_up() {
        let mut catalog = MemoryCatalog::default();
        catalog.create_schema("S", "S", Vec::new());
        let other = FutureGrant { action: FutureAction::Insert, ..grant("S", "D", true) };
        let grants = [
            grant("S", "B", true),
            grant("B", "C", false),
            grant("C", "X", false),
            other,
            grant("D", "Y", false),
            grant("E", "F", true),
            grant("F", "E", true),
        ];
        assert_eq!(standing(&catalog, &grants), [true, true, false, true, false, false, false]);
        assert_eq!(standing(&catalog, &[]), [false; 0]);
    }
}
