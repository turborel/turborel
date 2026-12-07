//! \[EXTENSION\] The grants of a script on the objects of a schema other
//! than tables (RULES.md D4165). Each kept grant of USAGE, UNDER, EXECUTE,
//! DEBUG or SELECT on one is a GRANT on the object, named as GRANT names
//! it [ISO/IEC 9075-2:2023 §12.3]. A routine, and a function a type's
//! definition made, is named by its specific name.

use super::super::{Cx, Script, qualified};
use super::{Grant, granted};
use crate::catalog::{QualifiedName, SYSTEM_GRANTOR, UsageDesc};

/// Adds the grants of `privilege` on `object`, named `on` after ON, kept
/// in `kept`, if the object's schema is scripted.
fn grants(cx: &Cx<'_>, script: &mut Script, (object, on): (&QualifiedName, &str), (privilege, kept): (&str, &[UsageDesc])) {
    if !cx.holds(&object.auth) {
        return;
    }
    for u in kept.iter().filter(|u| u.grantor != SYSTEM_GRANTOR) {
        let g = Grant {
            on: on.to_owned(),
            privileges: privilege.to_owned(),
            grantor: &u.grantor,
            grantee: u.grantee.as_deref(),
            grantable: u.grantable,
            hierarchy: false,
        };
        script.push(granted(cx, object, &g));
    }
}

/// The routine of specific name `specific` in schema `schema`.
fn routine(schema: &str, specific: &str) -> QualifiedName {
    QualifiedName { auth: schema.to_owned(), ident: specific.to_owned() }
}

/// `name` named as GRANT names an object of `word`.
fn named(word: &str, name: &QualifiedName) -> String {
    format!("{word} {}", qualified(name))
}

/// Adds the grants on every object of a schema but tables.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    let catalog = &cx.st.catalog;
    for d in catalog.domains() {
        grants(cx, script, (&d.name, &named("DOMAIN", &d.name)), ("USAGE", &d.usage));
    }
    for c in catalog.collations() {
        grants(cx, script, (&c.name, &named("COLLATION", &c.name)), ("USAGE", &c.usage));
    }
    for s in catalog.sequences() {
        grants(cx, script, (&s.name, &named("SEQUENCE", &s.name)), ("USAGE", &s.usage));
    }
    types(cx, script);
    for r in catalog.routines() {
        let on = named("SPECIFIC ROUTINE", &r.specific);
        grants(cx, script, (&r.specific, &on), ("EXECUTE", &r.execute));
        grants(cx, script, (&r.specific, &on), ("DEBUG", &r.debug));
    }
    for m in catalog.modules() {
        grants(cx, script, (&m.name, &named("MODULE", &m.name)), ("EXECUTE", &m.execute));
    }
    for g in catalog.graphs() {
        grants(cx, script, (&g.name, &named("PROPERTY GRAPH", &g.name)), ("SELECT", &g.select));
    }
    for m in &catalog.embeddings().models {
        grants(cx, script, (&m.name, &named("EMBEDDING MODEL", &m.name)), ("EXECUTE", &m.execute));
    }
    for x in catalog.xml_schemas() {
        grants(cx, script, (&x.name, &named("XML SCHEMA", &x.name)), ("USAGE", &x.usage));
    }
    for x in catalog.xquery_modules() {
        grants(cx, script, (&x.name, &named("XQUERY MODULE", &x.name)), ("USAGE", &x.usage));
    }
}

/// Adds the grants on the user-defined types and on the functions their
/// definitions made.
fn types(cx: &Cx<'_>, script: &mut Script) {
    let catalog = &cx.st.catalog;
    for t in catalog.user_types() {
        grants(cx, script, (&t.name, &named("TYPE", &t.name)), ("USAGE", &t.usage));
        for f in [&t.to_distinct, &t.to_source] {
            let specific = routine(&t.name.auth, &f.specific);
            grants(cx, script, (&specific, &named("SPECIFIC ROUTINE", &specific)), ("EXECUTE", &f.execute));
        }
    }
    for t in catalog.structured_types() {
        let on = named("TYPE", &t.name);
        grants(cx, script, (&t.name, &on), ("USAGE", &t.usage));
        grants(cx, script, (&t.name, &on), ("UNDER", &t.under));
        if let Some(f) = &t.constructor {
            let specific = routine(&t.name.auth, &f.specific);
            grants(cx, script, (&specific, &named("SPECIFIC ROUTINE", &specific)), ("EXECUTE", &f.execute));
        }
    }
}
