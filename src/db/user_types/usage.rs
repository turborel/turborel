//! USAGE on a distinct type and EXECUTE on its routines [ISO/IEC
//! 9075-2:2023 §12.2, §12.3, §12.7]. They are granted, and revoked with what
//! a revoke abandons [§12.7 GR12]. A schema whose owner is left with no
//! USAGE loses each column of a type based on the type [GR12h ii]. It loses
//! each type based on it [GR12j], dropped with CASCADE [GR12ag]. It also
//! loses each view, constraint, assertion and generation expression whose
//! owner needs what it does not hold after the revoke. These are found by
//! binding each again as the revoke leaves the privileges
//! (`user_types/uses.rs`).

use std::sync::Arc;

use super::super::definitions::Defined;
use super::super::generated::Column;
use super::super::revoke::Abandoned;
use super::super::{Completion, State, rule};
use crate::ast::{Action, DropBehavior, PrivilegeObject, RevokeStatement, TableName, TypeName};
use crate::binder::qualify;
use crate::catalog::{QualifiedName, Routine, UsageDesc, UserTypeDesc, Who, based_on, owner_of, sole};
use crate::error::{At, Code, Result, SqlError, SqlState};

/// Which privilege on a distinct type, or on one of its routines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// USAGE on the type.
    Usage,
    /// EXECUTE on the routine.
    Execute(Routine),
}

/// What a GRANT or REVOKE names. It is its object, its kind, its routine's
/// `<data type list>` if written, and its actions, or ALL PRIVILEGES.
type Named<'a> = (&'a TableName, PrivilegeObject, Option<&'a [TypeName]>, Option<&'a [Action]>);

/// The grants of `held` in `desc`.
fn grants(desc: &UserTypeDesc, held: Held) -> &[UsageDesc] {
    match held {
        Held::Usage => &desc.usage,
        Held::Execute(which) => &desc.routine(which).execute,
    }
}

/// The grants of `held` in `desc`, to change.
fn grants_mut(desc: &mut UserTypeDesc, held: Held) -> &mut Vec<UsageDesc> {
    match held {
        Held::Usage => &mut desc.usage,
        Held::Execute(which) => &mut desc.routine_mut(which).execute,
    }
}

/// Whether `who` holds `held` of `desc`, and whether grantably, a cell
/// enabling its schema's owner `owner` grantably.
fn holds(desc: &UserTypeDesc, held: Held, who: Who<'_>, owner: &str) -> (bool, bool) {
    match held {
        Held::Usage => desc.usage_of(who, owner),
        Held::Execute(which) => desc.execute_of(which, who, owner),
    }
}

/// `held` of `desc`, as a message names it.
fn described(desc: &UserTypeDesc, held: Held) -> String {
    match held {
        Held::Usage => format!("USAGE on type {}", desc.name),
        Held::Execute(which) => format!("EXECUTE on function {}.{}", desc.name.auth, desc.routine(which).name),
    }
}

/// A privilege on a distinct type or its routine as a REVOKE leaves it.
struct Revoked {
    /// The type's descriptor, without the grants revoked and those they
    /// took.
    desc: UserTypeDesc,
    /// Which privilege of it.
    held: Held,
    /// Whether a grantee named held no grant of it from the revoker
    /// [§12.7 GR4].
    warned: bool,
    /// Whether grants not named went with those that were [GR9].
    lost: bool,
    /// The views, constraints, assertions and generated columns abandoned.
    abandoned: Abandoned,
    /// The types based on it of the schemas whose owners hold no USAGE
    /// on it after the revoke [GR12j].
    types: Vec<QualifiedName>,
}

impl State {
    /// [ISO/IEC 9075-2:2023 §12.2] GRANT USAGE ON TYPE, or EXECUTE on one of
    /// a distinct type's routines, `p` by `auth`, its names in schema
    /// `schema`. It is granted if `auth` holds it grantably, else the
    /// statement raises a warning \[GR9\].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it grants another privilege [§12.3 SR4], or names no
    /// type or routine; -104 if `auth` holds no such privilege \[AR1\].
    pub(in crate::db) fn grant_on_type(&mut self, auth: &str, schema: &str, p: &crate::ast::PrivilegeDefinition) -> Result<Defined> {
        if let Some(granted) = self.grant_on_attribute_routine((auth, schema), p) {
            return granted;
        }
        let named = (&p.table, p.object, p.parameters.as_deref(), p.actions.as_deref());
        // [ISO/IEC 9075-2:2023 §10.6 SR3b] A method is named FOR its type.
        if let Some(udt) = &p.udt
            && let Some(method) = self.method_designated((auth, schema), named, udt)?
        {
            return self.grant_on_routine(auth, method, p);
        }
        if p.object == PrivilegeObject::Type && self.catalog.structured_type(&qualify(&p.table, schema)).is_some() {
            return self.grant_on_structured(auth, schema, p);
        }
        // [ISO/IEC 9075-2:2023 §10.6] An SQL routine, if one is named.
        if let Some(routine) = self.sql_routine_named((auth, schema), named)? {
            return self.grant_on_routine(auth, routine, p);
        }
        let (mut desc, held) =
            self.privilege_object((auth, schema), (&p.table, p.object, p.parameters.as_deref(), p.actions.as_deref()))?;
        let owner = owner_of(&*self.catalog, &desc.name.auth).to_owned();
        let (held_now, grantable) = holds(&desc, held, sole(&*self.catalog, auth), &owner);
        if !held_now {
            let msg = format!("[ISO/IEC 9075-2:2023 §12.2 AR1] {auth} holds no {}", described(&desc, held));
            return Err(SqlError::new(Code::Privilege, msg));
        }
        if !grantable {
            return Ok(Defined { completion: Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED), ..Defined::default() });
        }
        let list = grants_mut(&mut desc, held);
        for grantee in &p.grantees {
            match list.iter_mut().find(|u| u.grantor == auth && u.grantee == *grantee) {
                Some(u) => u.grantable |= p.grant_option,
                None => list.push(UsageDesc { grantor: auth.to_owned(), grantee: grantee.clone(), grantable: p.grant_option }),
            }
        }
        self.put_type(desc);
        Ok(Defined::default())
    }

    /// [ISO/IEC 9075-2:2023 §12.7] REVOKE USAGE ON TYPE, or EXECUTE on one of
    /// a distinct type's routines, `r` by `auth`, its names in schema
    /// `schema`. The grants `auth` made those it names go, or only their
    /// grant option. With CASCADE what that abandons goes too, and the
    /// columns it loses are gone already (`Session::dropping_generations`).
    /// The statement raises a warning if a grantee it names holds no grant
    /// of it from `auth` \[GR4\].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it revokes another privilege [§12.3 SR4], or names
    /// no type or routine; with RESTRICT, -103 and SQLSTATE 2B000 if it
    /// abandons anything \[GR12q\].
    pub(in crate::db) fn revoke_on_type(&mut self, (auth, schema): (&str, &str), r: &RevokeStatement) -> Result<Defined> {
        if let Some(revoked) = self.revoke_on_attribute_routine((auth, schema), r) {
            return revoked;
        }
        if let Some(udt) = &r.udt
            && let Some(method) =
                self.method_designated((auth, schema), (&r.table, r.object, r.parameters.as_deref(), r.actions.as_deref()), udt)?
        {
            return self.revoke_on_routine(auth, method, r);
        }
        if r.object == PrivilegeObject::Type && self.catalog.structured_type(&qualify(&r.table, schema)).is_some() {
            return self.revoke_on_structured((auth, schema), r);
        }
        if let Some(routine) =
            self.sql_routine_named((auth, schema), (&r.table, r.object, r.parameters.as_deref(), r.actions.as_deref()))?
        {
            return self.revoke_on_routine(auth, routine, r);
        }
        let revoked = self.type_revoked((auth, schema), r)?;
        let lost = self.columns_revoked(&revoked);
        if r.behavior == DropBehavior::Restrict
            && (revoked.lost || !revoked.abandoned.is_empty() || !revoked.types.is_empty() || !lost.is_empty())
        {
            let what = match (revoked.types.first(), lost.first()) {
                (Some(t), _) => format!("type {t}"),
                (None, Some((t, c))) => format!("column {t}.{c}"),
                (None, None) => {
                    if revoked.abandoned.is_empty() {
                        "a grant of it".to_owned()
                    } else {
                        revoked.abandoned.first()
                    }
                }
            };
            let msg = format!(
                "[ISO/IEC 9075-2:2023 §12.7 GR12q] revoking {} abandons {what}: revoke it with CASCADE",
                described(&revoked.desc, revoked.held)
            );
            return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::DEPENDENT_PRIVILEGES));
        }
        self.put_type(revoked.desc);
        let (mut dropped, locks) = self.destroy(Arc::clone(&self.catalog), &revoked.abandoned)?;
        let mut locks = locks;
        // [GR12ag] Each type abandoned is dropped as DROP TYPE CASCADE
        // drops it.
        for t in revoked.types.iter().filter(|t| self.catalog.user_type(t).is_some()).cloned().collect::<Vec<_>>() {
            let taken = self.drop_user_type(&t, true)?;
            locks.extend(taken.names.iter().cloned().map(|name| (name, crate::txn::LockMode::Exclusive)));
            dropped.absorb(taken);
        }
        let completion = if revoked.warned { Completion::Warning(SqlState::PRIVILEGE_NOT_REVOKED) } else { Completion::Success };
        Ok(Defined { completion, dropped, locks, ..Defined::default() })
    }

    /// The columns REVOKE `r` by `auth` of a privilege on a distinct type
    /// or its routine, its names in schema `schema`, loses. These are those
    /// of a type based on it, of the tables of each schema whose owner it
    /// leaves with no USAGE [§12.7 GR12h ii]. They are also the generated
    /// columns whose generation expressions need what is revoked [GR12h iv],
    /// or name a type it abandons.
    ///
    /// # Errors
    ///
    /// As `revoke_on_type` fails, but for the refusal of RESTRICT.
    pub(in crate::db) fn type_columns_revoked(&self, (auth, schema): (&str, &str), r: &RevokeStatement) -> Result<Vec<Column>> {
        if let Some(columns) = self.attribute_routine_columns((auth, schema), r) {
            return columns;
        }
        if let Some(udt) = &r.udt
            && let Some(method) =
                self.method_designated((auth, schema), (&r.table, r.object, r.parameters.as_deref(), r.actions.as_deref()), udt)?
        {
            return Ok(self.routine_columns_revoked(auth, method, r));
        }
        if r.object == PrivilegeObject::Type && self.catalog.structured_type(&qualify(&r.table, schema)).is_some() {
            return self.structured_columns_revoked((auth, schema), r);
        }
        if let Some(routine) =
            self.sql_routine_named((auth, schema), (&r.table, r.object, r.parameters.as_deref(), r.actions.as_deref()))?
        {
            return Ok(self.routine_columns_revoked(auth, routine, r));
        }
        Ok(self.columns_revoked(&self.type_revoked((auth, schema), r)?))
    }

    /// The columns `revoked` loses.
    fn columns_revoked(&self, revoked: &Revoked) -> Vec<Column> {
        let mut columns = revoked.abandoned.columns.clone();
        if revoked.held == Held::Usage {
            let owner = owner_of(&*self.catalog, &revoked.desc.name.auth).to_owned();
            let unheld = |s: &str| !revoked.desc.usage_of(sole(&*self.catalog, owner_of(&*self.catalog, s)), &owner).0;
            for t in self.catalog.tables().into_iter().filter(|t| unheld(&t.name.auth)) {
                let of = t.columns.iter().filter(|c| crate::db::structured::names_type(&c.data_type, &revoked.desc.name));
                columns.extend(of.map(|c| (t.name.clone(), c.name.clone())));
            }
        }
        for c in self.columns_lost_with(&revoked.types, &|_| true) {
            if !columns.contains(&c) {
                columns.push(c);
            }
        }
        columns
    }

    /// The privilege REVOKE `r` by `auth` names, its names in schema
    /// `schema`, as it leaves it, and what that abandons.
    fn type_revoked(&self, (auth, schema): (&str, &str), r: &RevokeStatement) -> Result<Revoked> {
        let (mut desc, held) =
            self.privilege_object((auth, schema), (&r.table, r.object, r.parameters.as_deref(), r.actions.as_deref()))?;
        let owner = owner_of(&*self.catalog, &desc.name.auth).to_owned();
        let named = |u: &UsageDesc| u.grantor == auth && r.grantees.contains(&u.grantee);
        let before = grants(&desc, held).to_vec();
        let warned = !r.grantees.iter().all(|g| before.iter().any(|u| u.grantor == auth && u.grantee == *g));
        if r.grant_option_for {
            grants_mut(&mut desc, held).iter_mut().filter(|u| named(u)).for_each(|u| u.grantable = false);
        } else {
            grants_mut(&mut desc, held).retain(|u| !named(u));
        }
        // [GR9] A grant whose grantor holds no grant option is abandoned.
        // Each pass but the last takes one at least, so there are no more
        // passes than grants.
        for _ in 0..before.len() {
            let kept = desc.clone();
            grants_mut(&mut desc, held).retain(|u| holds(&kept, held, sole(&*self.catalog, &u.grantor), &owner).1);
            if grants(&desc, held).len() == grants(&kept, held).len() {
                break;
            }
        }
        let lost = before.iter().any(|u| !named(u) && !grants(&desc, held).contains(u));
        let mut after = self.clone();
        let mut catalog = self.catalog.duplicate();
        catalog.put_user_type(desc.clone());
        after.catalog = Arc::from(catalog);
        let abandoned = self.abandoned_in(&after, &|e| e.code == Code::Privilege);
        let types = if held == Held::Usage { after.types_unheld(&desc, &owner) } else { Vec::new() };
        Ok(Revoked { desc, held, warned, lost, abandoned, types })
    }

    /// [ISO/IEC 9075-2:2023 §12.7 GR12j] The types other than `desc`'s
    /// whose sources are based on it, of the schemas whose owners hold no
    /// USAGE on it, its schema's owner `owner`.
    pub(in crate::db) fn types_unheld(&self, desc: &UserTypeDesc, owner: &str) -> Vec<QualifiedName> {
        let unheld = |s: &str| !desc.usage_of(sole(&*self.catalog, owner_of(&*self.catalog, s)), owner).0;
        let of = self.catalog.user_types().into_iter().filter(|t| t.name != desc.name && unheld(&t.name.auth));
        of.filter(|t| based_on(&t.source, &desc.name)).map(|t| t.name.clone()).collect()
    }

    /// The distinct type, and which privilege on it or its routine, a
    /// GRANT or REVOKE by `auth` names, its names in schema `schema`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if its actions are not the object's [§12.3 SR4], or it
    /// names no type or routine.
    fn privilege_object(
        &self,
        (auth, schema): (&str, &str),
        (name, object, parameters, actions): Named<'_>,
    ) -> Result<(UserTypeDesc, Held)> {
        let (wanted, kind) = if object == PrivilegeObject::Type { (Action::Usage, "USAGE") } else { (Action::Execute, "EXECUTE") };
        if let Some(a) = actions.and_then(|list| list.iter().find(|a| **a != wanted)) {
            let cited = match (a, object) {
                (Action::Under, PrivilegeObject::Type) => {
                    "SR4c] UNDER is a privilege of a structured type, not of a distinct type".to_owned()
                }
                (_, PrivilegeObject::Type) => format!("SR4a] of a user-defined type, {kind} alone is granted or revoked"),
                (_, _) => format!("SR4d] of a routine, {kind} alone is granted or revoked"),
            };
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §12.3 {cited}")).or_at(name.at));
        }
        let qn = qualify(name, schema);
        if object == PrivilegeObject::Type {
            return Ok((self.user_type_named(&qn, "§12.3 SR7").or_at(name.at)?, Held::Usage));
        }
        let (desc, which) = self.routine_designated(&qn, (object, parameters), auth).or_at(name.at)?;
        Ok((desc, Held::Execute(which)))
    }

    /// [ISO/IEC 9075-2:2023 §10.6] The routine `qn` designates, of the
    /// kind `object`. It is the one of its specific name \[SR1\]. Else it is
    /// the one function of its name, or the one whose parameter's type is
    /// that of the `<data type list>` `parameters` [SR3c, §9.30], each type
    /// in it named as `auth` may.
    fn routine_designated(
        &self,
        qn: &QualifiedName,
        (object, parameters): (PrivilegeObject, Option<&[TypeName]>),
        auth: &str,
    ) -> Result<(UserTypeDesc, Routine)> {
        let (specific, routine_type) = match object {
            PrivilegeObject::SpecificRoutine(t) => (true, Some(t)),
            PrivilegeObject::Routine(t) => (false, Some(t)),
            PrivilegeObject::Table
            | PrivilegeObject::Domain
            | PrivilegeObject::Collation
            | PrivilegeObject::CharacterSet
            | PrivilegeObject::Sequence
            | PrivilegeObject::Module
            | PrivilegeObject::Graph
            | PrivilegeObject::Model
            | PrivilegeObject::XmlSchema
            | PrivilegeObject::XQueryModule
            | PrivilegeObject::Type => (false, None),
        };
        let types = match parameters {
            Some(list) => {
                Some(list.iter().map(|t| self.data_type_of(t, (&qn.auth, sole(&*self.catalog, auth)))).collect::<Result<Vec<_>>>()?)
            }
            None => None,
        };
        let found = self.type_functions(qn, (specific, routine_type), types.as_deref());
        if let [one] = found.as_slice() {
            return Ok(one.clone());
        }
        if specific && found.is_empty() {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §10.6 SR1] there is no routine of specific name {qn}")));
        }
        Err(rule(format!("[ISO/IEC 9075-2:2023 §10.6 SR3c] {qn} designates not exactly one function")))
    }

    /// Records `desc`.
    fn put_type(&mut self, desc: UserTypeDesc) {
        let mut catalog = self.catalog.duplicate();
        catalog.put_user_type(desc);
        self.catalog = Arc::from(catalog);
    }
}
