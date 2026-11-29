//! [ISO/IEC 9075:1992 §11.37 SR9, SR11] The privileges granted on a
//! catalog's tables and views, and which of them stand. One stands while
//! its grantor holds it with grant option by those that stand.

use crate::catalog::{Actions, Catalog, PrivilegeDesc, QualifiedName, SYSTEM_GRANTOR, applicable, merged, sole};

use super::Granted;

/// Every privilege granted on every table and view of `catalog`.
pub(in crate::db) fn granted(catalog: &dyn Catalog) -> Vec<Granted> {
    let mut all = Vec::new();
    for name in granted_on(catalog) {
        for p in catalog.privileges(&name) {
            all.extend(p.actions.each().into_iter().map(|privilege| Granted {
                grantor: p.grantor.clone(),
                grantee: p.grantee.clone(),
                table: p.table.clone(),
                privilege,
                grantable: p.grantable,
            }));
        }
    }
    all
}

/// `catalog`, the privileges granted on its tables and views `grants`.
pub(in crate::db) fn with_grants(catalog: &dyn Catalog, grants: &[&Granted]) -> Box<dyn Catalog> {
    let mut next = catalog.duplicate();
    set_grants(&mut *next, &granted_on(catalog), grants);
    next
}

/// The tables and views of `catalog`, whose privileges `set_grants` sets.
fn granted_on(catalog: &dyn Catalog) -> Vec<QualifiedName> {
    catalog.tables().into_iter().map(|t| t.name.clone()).chain(catalog.views().into_iter().map(|v| v.name.clone())).collect()
}

/// Sets the privileges of each of `names` in `next` to those of `grants`.
fn set_grants(next: &mut dyn Catalog, names: &[QualifiedName], grants: &[&Granted]) {
    for name in names {
        let descs = grants.iter().filter(|g| g.table == *name).map(|g| PrivilegeDesc {
            grantor: g.grantor.clone(),
            grantee: g.grantee.clone(),
            table: g.table.clone(),
            actions: Actions::of([g.privilege.clone()]),
            grantable: g.grantable,
        });
        next.set_privileges(name, merged(descs.collect()));
    }
}

/// Which of `grants` stand in `catalog`. One stands if its grantor holds
/// its privilege with grant option by those that stand. The set is found
/// as a fixed point, starting from none, on one copy of the catalog.
pub(in crate::db) fn standing(catalog: &dyn Catalog, grants: &[Granted]) -> Vec<bool> {
    let (mut held, names) = (catalog.duplicate(), granted_on(catalog));
    let mut stands = vec![false; grants.len()];
    loop {
        let now: Vec<&Granted> = grants.iter().zip(&stands).filter(|(_, s)| **s).map(|(g, _)| g).collect();
        set_grants(&mut *held, &names, &now);
        // [ISO/IEC 9075-2:2023 §11.49 GR6] A grant by the special grantor
        // stands as its trigger does.
        let holds = |g: &Granted| {
            g.grantor == SYSTEM_GRANTOR || applicable(&*held, sole(&*held, &g.grantor), &g.table).1.each().contains(&g.privilege)
        };
        let next: Vec<bool> = grants.iter().map(holds).collect();
        if next == stands {
            return stands;
        }
        stands = next;
    }
}
