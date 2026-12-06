//! \[EXTENSION\] The roles of a script and their grants (RULES.md D4165).
//! A role is made by CREATE ROLE run as the identifier that made it, the
//! grantee of its grant by the system [ISO/IEC 9075-2:2023 §12.4 GR2], so
//! it holds the role WITH ADMIN OPTION again. A role made by a role is
//! made with WITH ADMIN CURRENT_ROLE by the owner acting as that role. A
//! user that made roles and may make them no more is let make them while
//! its roles are made, and refused again after.
//!
//! Each grant of a role is a GRANT run as its grantor [§12.5], WITH ADMIN
//! OPTION where it was, GRANTED BY CURRENT_ROLE of a grantor that is a
//! role. A grant by a grantee comes after the grant that let it grant.
//! The grants of roles come before the rows, as whom a later statement
//! acts as may hold its power by them.

use std::collections::BTreeMap;

use super::super::{Acting, Cx, Item, Phase, Script, Space, global, ident};
use super::users::{allowed, altered, creator};
use crate::catalog::{QualifiedName, RoleAuthorization, SYSTEM_GRANTOR, predefined};

/// \[EXTENSION\] The kind of a row that makes a role.
const ROLE: &str = "ROLE";
/// \[EXTENSION\] The kind of a row that grants a role.
const ROLE_GRANT: &str = "ROLE GRANT";

/// The roles each user that may create roles no more made, which it is
/// let make while they are made.
type Refused = BTreeMap<String, Vec<QualifiedName>>;

/// Adds the statements that make each role and grant the roles.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) {
    let roles = cx.st.catalog.roles();
    let mut refused = Refused::new();
    for name in roles.names.iter().filter(|n| !predefined(n)) {
        script.push(made(cx, name, &mut refused));
    }
    for (user, roles_made) in refused {
        script.push(allowed(&user));
        script.push(altered(&user, "NO CREATE ROLE").needing_all(roles_made.into_iter().map(|r| (Space::Role, r))));
    }
    for grant in roles.authorizations.iter().filter(|a| a.grantor != SYSTEM_GRANTOR) {
        script.push(granted(cx, grant));
    }
}

/// CREATE ROLE `name`, run as the identifier that made it. A user that
/// may create roles no more is kept in `refused` with the role.
fn made(cx: &Cx<'_>, name: &str, refused: &mut Refused) -> Item {
    let role = global(name);
    let item = Item::new(Phase::Before, ROLE, format!("CREATE ROLE {}", ident(name))).defining(Space::Role, &role);
    match cx.acting_as(&made_by(cx, name)) {
        Acting::Owner => item,
        Acting::Role(r) => {
            let mut item = item.needing(Space::Role, &global(&r));
            item.sql.push_str(" WITH ADMIN CURRENT_ROLE");
            item.acted_by(Acting::Role(r))
        }
        Acting::User(u) => {
            if !cx.st.users.creates_roles(&u) {
                refused.entry(u.clone()).or_default().push(role);
            }
            item.needing(Space::User, &global(&u)).needing(Space::Other, &creator(&u)).acted_by(Acting::User(u))
        }
    }
}

/// The identifier that made the role `name`, the grantee of its grant by
/// the system, or the owner if none is kept.
fn made_by(cx: &Cx<'_>, name: &str) -> String {
    let roles = cx.st.catalog.roles();
    let by_system = roles.authorizations.iter().find(|a| a.role == name && a.grantor == SYSTEM_GRANTOR);
    by_system.and_then(|a| a.grantee.clone()).unwrap_or_else(|| cx.owner.to_owned())
}

/// Whom a statement on the role `name` that its holder WITH ADMIN OPTION
/// runs acts as, the identifier that made it, or the owner of a role the
/// database supplies.
pub(in crate::db::direct::script) fn role_acting(cx: &Cx<'_>, name: &str) -> Acting {
    if predefined(name) { Acting::Owner } else { cx.acting_as(&made_by(cx, name)) }
}

/// The name of the grant of role `role` to `grantee`, which a grant of it
/// by that grantee needs.
fn grant_of(role: &str, grantee: &str) -> QualifiedName {
    QualifiedName { auth: format!("GRANT ROLE {role}"), ident: grantee.to_owned() }
}

/// The GRANT of `grant`, run as its grantor.
fn granted(cx: &Cx<'_>, grant: &RoleAuthorization) -> Item {
    let grantee = grant.grantee.as_deref().map_or_else(|| "PUBLIC".to_owned(), ident);
    let mut sql = format!("GRANT {} TO {grantee}", ident(&grant.role));
    if grant.grantable {
        sql.push_str(" WITH ADMIN OPTION");
    }
    let acting = cx.acting_as(&grant.grantor);
    if matches!(acting, Acting::Role(_)) {
        sql.push_str(" GRANTED BY CURRENT_ROLE");
    }
    let role = global(&grant.role);
    let mut item = Item::new(Phase::Before, ROLE_GRANT, sql).of(&role).needing(Space::Role, &role);
    item = item.needing(Space::Other, &grant_of(&grant.role, &grant.grantor));
    if let Some(to) = &grant.grantee {
        item.defines.push((Space::Other, grant_of(&grant.role, to)));
        item = item.needing(space_of(cx, to), &global(to));
    }
    item.needing(space_of(cx, &grant.grantor), &global(&grant.grantor)).acted_by(acting)
}

/// The space of the authorization identifier `who`, a role's or a user's.
fn space_of(cx: &Cx<'_>, who: &str) -> Space {
    if cx.st.catalog.roles().is_role(who) { Space::Role } else { Space::User }
}
