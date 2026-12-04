//! \[EXTENSION\] The users a holder of USER_ADMIN does not reach for what
//! they hold, beside the owner, the holders and itself (RULES.md D3060 to
//! D3062). A holder gives no user more than it has (RULES.md D2745), and
//! takes over none that has more. Taking one over, by its password or its
//! way of signing in, would give the holder what that user holds. So a
//! holder alters, drops and ends the connections of no user the owner
//! protects, that holds BACKUP or MONITOR, or that holds a role, a right
//! or a privilege the holder does not.
//!
//! Each role a user holds is read the one way, from the role
//! authorizations, so a role the database predefines and one the owner
//! created are alike, and a role added later is covered unchanged.

use std::collections::BTreeSet;

use crate::catalog::{Actions, Catalog, QualifiedName, Roles, UsageDesc, Who, applicable, owner_of, usage_held};
use crate::db::State;
use crate::system::{BACKUP, MONITOR, granted_well_known};

/// The roles that put a user out of every holder's reach, whoever else
/// holds them, as each is a power over the whole database (RULES.md
/// D3061).
const BEYOND_EVERY_HOLDER: [&str; 2] = [BACKUP, MONITOR];

/// A privilege granted on one object by a list of grants. It is the
/// privilege's name, the object's schema and its name, and the grants.
type Granted<'a> = (&'static str, (&'a str, &'a str), &'a [UsageDesc]);

impl State {
    /// \[EXTENSION\] Why the holder `by` does not reach the user `target`,
    /// if it does not. The owner protects it (RULES.md D3062), it holds
    /// BACKUP or MONITOR (RULES.md D3061), or it holds what `by` does not
    /// (RULES.md D3060). A name no user's is reached, as the rules of a new
    /// user's name are another's (RULES.md D2744).
    pub(super) fn beyond_reach(&self, by: &str, target: &str) -> Option<String> {
        self.beyond(by, target, true)
    }

    /// \[EXTENSION\] Whether the holder `by` grants and revokes MONITOR and
    /// BACKUP for the user `target` (RULES.md D3001, D3067). It must manage
    /// the user and reach it as `beyond_reach` says, but with MONITOR and
    /// BACKUP left out, so it takes back a role it gave. The owner does.
    pub(crate) fn grants_well_known_to(&self, by: &str, target: &str) -> bool {
        let holder = self.user_admin(by) && self.unmanaged(by, target).is_none();
        self.users.owner() == Some(by) || (holder && self.beyond(by, target, false).is_none())
    }

    /// Why `by` does not reach `target`, as `beyond_reach` says, with MONITOR
    /// and BACKUP counted only if `well_known`.
    fn beyond(&self, by: &str, target: &str, well_known: bool) -> Option<String> {
        if !self.users.exists(target) {
            return None;
        }
        if self.users.protected(target) {
            return Some(format!("RULES.md D3062: the database's owner protects {target} from every holder of USER_ADMIN"));
        }
        let counted = BEYOND_EVERY_HOLDER.into_iter().filter(|_| well_known);
        if let Some(role) = counted.find(|r| granted_well_known(self, target, r)) {
            return Some(format!("RULES.md D3061: {target} holds {role}, which puts it out of the reach of every holder of USER_ADMIN"));
        }
        let held = self.held_beyond(by, target, well_known)?;
        Some(format!("RULES.md D3060: {target} holds {held} and {by} does not, so as a holder of USER_ADMIN {by} does not reach it"))
    }

    /// What the user `target` holds that the holder `by` does not, if
    /// anything. That is a role applicable to it and not to `by` [ISO/IEC
    /// 9075-2:2023 §4.42.4], the right to create roles, a schema it owns,
    /// which no grant gives, or a privilege granted to it that `by` holds
    /// by none of its identifiers, or holds but not grantably where it
    /// holds it grantably. A role or privilege granted to PUBLIC both hold.
    /// MONITOR and BACKUP are compared only if `well_known`.
    fn held_beyond(&self, by: &str, target: &str, well_known: bool) -> Option<String> {
        let cat = &*self.catalog;
        let roles = cat.roles();
        let mine = roles.applicable(&[by]);
        let compared = |r: &&str| well_known || !BEYOND_EVERY_HOLDER.contains(r);
        if let Some(role) = roles.applicable(&[target]).into_iter().filter(compared).find(|r| !mine.contains(r)) {
            return Some(format!("the role {role}"));
        }
        if self.users.creates_roles(target) && !self.users.creates_roles(by) {
            return Some("the right to create roles".to_owned());
        }
        if let Some(schema) = cat.schemas().into_iter().find(|s| cat.schema_owner(s) == Some(target)) {
            return Some(format!("the schema {schema}, as its owner,"));
        }
        let cells = cells(roles, by, &mine);
        tables_beyond(cat, &cells, target).or_else(|| usage_beyond(cat, &cells, target))
    }
}

/// The cells whose privileges are those `by` holds. It is `by` alone, and
/// `by` with each role applicable to it, `mine`, as its current role
/// [ISO/IEC 9075-2:2023 §4.42.4].
fn cells<'a>(roles: &'a Roles, by: &'a str, mine: &BTreeSet<&'a str>) -> Vec<Who<'a>> {
    let mut cells = vec![Who::sole(roles, by)];
    cells.extend(mine.iter().map(|role| Who { auth: by, role: Some(*role), roles }));
    cells
}

/// The first privilege on a table or view granted to `target` that the
/// holder, of `cells`, lacks, or lacks grantably where `target` has it
/// grantably, named with its object.
fn tables_beyond(cat: &dyn Catalog, cells: &[Who<'_>], target: &str) -> Option<String> {
    let tables = cat.tables().into_iter().map(|t| (&t.name, &t.columns));
    for (name, columns) in tables.chain(cat.views().into_iter().map(|v| (&v.name, &v.columns))) {
        let (mut held, mut grantable) = (Actions::default(), Actions::default());
        for p in cat.privileges(name).into_iter().filter(|p| p.grantee.as_deref() == Some(target)) {
            held.add(&p.actions);
            if p.grantable {
                grantable.add(&p.actions);
            }
        }
        if held.is_empty() {
            continue;
        }
        let (mut mine, mut mine_grantable) = (Actions::default(), Actions::default());
        for cell in cells {
            let (h, g) = applicable(cat, *cell, name);
            mine.add(&h);
            mine_grantable.add(&g);
        }
        let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        if let Some(missing) = mine.missing(&held, &names) {
            return Some(format!("{missing} on {name}"));
        }
        if let Some(missing) = mine_grantable.missing(&grantable, &names) {
            return Some(format!("{missing} on {name} WITH GRANT OPTION"));
        }
    }
    None
}

/// The first privilege of USAGE, UNDER, EXECUTE, DEBUG or SELECT on an
/// object of `cat` granted to `target` that the holder, of `cells`, lacks,
/// or lacks grantably where `target` has it grantably, named with its
/// object.
fn usage_beyond(cat: &dyn Catalog, cells: &[Who<'_>], target: &str) -> Option<String> {
    granted_lists(cat).into_iter().find_map(|(what, (schema, ident), usage)| {
        let theirs: Vec<&UsageDesc> = usage.iter().filter(|u| u.grantee.as_deref() == Some(target)).collect();
        if theirs.is_empty() {
            return None;
        }
        let grantable = theirs.iter().any(|u| u.grantable);
        let owner = owner_of(cat, schema);
        let held: Vec<(bool, bool)> = cells.iter().map(|c| usage_held(usage, *c, owner)).collect();
        let (mine, mine_grantable) = (held.iter().any(|h| h.0), held.iter().any(|h| h.1));
        if !mine {
            return Some(format!("{what} on {schema}.{ident}"));
        }
        (grantable && !mine_grantable).then(|| format!("{what} on {schema}.{ident} WITH GRANT OPTION"))
    })
}

/// The schema and the name of `name`.
fn named(name: &QualifiedName) -> (&str, &str) {
    (&name.auth, &name.ident)
}

/// Every list of grants of a privilege on one object of `cat` but a table
/// or view, as `Granted`.
fn granted_lists(cat: &dyn Catalog) -> Vec<Granted<'_>> {
    let mut all: Vec<Granted<'_>> = Vec::new();
    all.extend(cat.domains().into_iter().map(|d| ("USAGE", named(&d.name), d.usage.as_slice())));
    all.extend(cat.collations().into_iter().map(|c| ("USAGE", named(&c.name), c.usage.as_slice())));
    all.extend(cat.sequences().into_iter().map(|s| ("USAGE", named(&s.name), s.usage.as_slice())));
    for t in cat.user_types() {
        all.push(("USAGE", named(&t.name), t.usage.as_slice()));
        all.push(("EXECUTE", (t.name.auth.as_str(), t.to_distinct.specific.as_str()), t.to_distinct.execute.as_slice()));
        all.push(("EXECUTE", (t.name.auth.as_str(), t.to_source.specific.as_str()), t.to_source.execute.as_slice()));
    }
    for t in cat.structured_types() {
        all.push(("USAGE", named(&t.name), t.usage.as_slice()));
        all.push(("UNDER", named(&t.name), t.under.as_slice()));
    }
    all.extend(cat.xml_schemas().into_iter().map(|x| ("USAGE", named(&x.name), x.usage.as_slice())));
    all.extend(cat.xquery_modules().into_iter().map(|m| ("USAGE", named(&m.name), m.usage.as_slice())));
    for r in cat.routines() {
        all.push(("EXECUTE", named(&r.specific), r.execute.as_slice()));
        all.push(("DEBUG", named(&r.specific), r.debug.as_slice()));
    }
    all.extend(cat.modules().into_iter().map(|m| ("EXECUTE", named(&m.name), m.execute.as_slice())));
    all.extend(cat.graphs().into_iter().map(|g| ("SELECT", named(&g.name), g.select.as_slice())));
    all.extend(cat.embeddings().models.iter().map(|m| ("EXECUTE", named(&m.name), m.execute.as_slice())));
    all
}
