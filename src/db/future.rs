//! \[EXTENSION\] RULES.md D3030 GRANT and REVOKE on a `<schema object set>`,
//! the tables, views or sequence generators a schema holds now, or those
//! created in it from now on (`parser/privileges/objects.rs`).
//!
//! ON ALL grants or revokes on each object of the kind the schema holds,
//! one at a time, by the rules of a GRANT or REVOKE naming it, so what the
//! grantor does not hold with grant option is not granted and the
//! statement warns of it (RULES.md D3035).
//!
//! ON FUTURE records a privilege descriptor of each privilege for each
//! grantee (`catalog/future.rs`). Each object later created in the schema
//! is granted those whose grantor holds them on it with grant option, in
//! the statement that creates it, by whoever runs that (`future/apply.rs`).
//! Only the schema's owner, or a grantee of the privilege on its future
//! objects WITH GRANT OPTION, grants it (RULES.md D3032). A REVOKE takes
//! the descriptors away, or their grant option alone, and leaves the
//! privileges objects took before. What its grantor then no longer holds
//! grantably is abandoned, as of any privilege, so RESTRICT refuses it and
//! CASCADE takes it too (RULES.md D3034).
//!
//! Each statement locks its schema exclusively, which a CREATE in the
//! schema holds shared, so no object is created between what a statement
//! saw and its commit, and a replay finds what it found (RULES.md D3036).
//! One of many schemas locks the name `future_lock` gives, which every
//! CREATE of a table, view or sequence generator holds shared (RULES.md
//! D3256). Each is logged as its text, as every schema statement is.

mod apply;
mod wide;

use std::sync::Arc;

pub(super) use apply::standing;

use super::definitions::Defined;
use super::{Completion, State, rule};
use crate::ast::{
    Action, DropBehavior, ObjectSet, PrivilegeDefinition, RevokeStatement, SchemaObjects, SchemaPrivileges, SchemaScope, TableName,
};
use crate::catalog::{FutureAction, FutureGrant, QualifiedName, TemporaryKind, applicable, module_of_schema, owner_of, sole};
use crate::error::{At, Code, Result, SqlError, SqlState};
use crate::settings::CATALOG_NAME;
use crate::txn::LockMode;

/// \[EXTENSION\] RULES.md D3256 The name a statement on the sets of many
/// schemas locks exclusively, and each CREATE of a table, view or sequence
/// generator shared. It names no object, so no other statement takes it.
/// It is the name of the Definition Schema's table of those privileges.
pub(super) fn future_lock() -> QualifiedName {
    QualifiedName { auth: crate::system::DEFINITION_SCHEMA.to_owned(), ident: "FUTURE_PRIVILEGES".to_owned() }
}

/// The name a statement on `set` locks, its schema's, or `future_lock` of
/// many schemas, in the definitions `st`.
///
/// # Errors
///
/// SQLCODE -103 and SQLSTATE 3F000 if the set names a catalog other than
/// the one there is.
pub(super) fn set_lock(st: &State, set: &ObjectSet) -> Result<QualifiedName> {
    let SchemaScope::Schema(schema) = &set.scope else { return Ok(future_lock()) };
    let ours = st.settings.get(CATALOG_NAME).to_string();
    if let Some(other) = set.catalog.as_ref().filter(|c| **c != ours.trim_end()) {
        let msg = format!("[EXTENSION] RULES.md D3030: the one catalog is {}, not {other}", ours.trim_end());
        return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME).or_at(set.at));
    }
    Ok(QualifiedName::of_schema(schema))
}

/// The objects of `kind` the statements name, in plural, as a message
/// names them.
pub(super) const fn kind_name(kind: SchemaObjects) -> &'static str {
    match kind {
        SchemaObjects::Tables => "tables",
        SchemaObjects::Views => "views",
        SchemaObjects::Sequences => "sequence generators",
    }
}

/// The future objects of `kind` of `scope`, as a message names them.
pub(super) fn future_named(scope: &SchemaScope, kind: SchemaObjects) -> String {
    let kind = kind_name(kind);
    match scope {
        SchemaScope::Schema(s) => format!("schema {s}'s future {kind}"),
        SchemaScope::All => format!("every schema's future {kind}"),
        SchemaScope::OwnedBy(u) => format!("the future {kind} of the schemas {u} owns"),
    }
}

/// \[EXTENSION\] RULES.md D3031 The privilege on the objects of a set that
/// `action` names.
///
/// # Errors
///
/// SQLCODE -103 if it names columns, or is not a privilege on a table, a
/// view or a sequence generator.
fn future_action(action: &Action) -> Result<FutureAction> {
    match action {
        Action::Select => Ok(FutureAction::Select),
        Action::Insert(None) => Ok(FutureAction::Insert),
        Action::Update(None) => Ok(FutureAction::Update),
        Action::Delete => Ok(FutureAction::Delete),
        Action::References(None) => Ok(FutureAction::References),
        Action::Trigger => Ok(FutureAction::Trigger),
        Action::Usage => Ok(FutureAction::Usage),
        Action::Insert(Some(_)) | Action::Update(Some(_)) | Action::References(Some(_)) => {
            Err(rule("[EXTENSION] RULES.md D3031: a privilege on ALL or FUTURE objects of a schema names no columns"))
        }
        Action::Execute | Action::Under | Action::Debug | Action::SelectMethods => {
            Err(rule("[EXTENSION] RULES.md D3031: EXECUTE, UNDER, DEBUG and SELECT of methods are no privileges on ALL or FUTURE objects"))
        }
    }
}

/// \[EXTENSION\] RULES.md D3031 The privileges `actions` names on the
/// objects of `kind`, each once, or every one of theirs for ALL
/// PRIVILEGES.
///
/// # Errors
///
/// SQLCODE -103 as `future_action`, or if one is not a privilege of that
/// kind of object.
fn asked(kind: SchemaObjects, actions: Option<&[Action]>) -> Result<Vec<FutureAction>> {
    let Some(list) = actions else { return Ok(FutureAction::of(kind).to_vec()) };
    let mut asked = Vec::new();
    for action in list {
        let one = future_action(action)?;
        if !FutureAction::of(kind).contains(&one) {
            return Err(rule(format!("[EXTENSION] RULES.md D3031: {} is no privilege on {}", one.name(), kind_name(kind))));
        }
        if !asked.contains(&one) {
            asked.push(one);
        }
    }
    Ok(asked)
}

/// Whether `g` and `h` are of the same privilege on the same set of future
/// objects.
fn same_privilege(g: &FutureGrant, h: &FutureGrant) -> bool {
    g.scope == h.scope && g.kind == h.kind && g.action == h.action
}

/// Whether `g` is of the set `set`.
fn of_set(g: &FutureGrant, set: &ObjectSet) -> bool {
    g.scope == set.scope && g.kind == set.kind
}

/// The `<table name>` a grant on the object `name` of a set writes, at
/// `at`.
fn named(name: &QualifiedName, at: usize) -> TableName {
    TableName { auth: Some(name.auth.clone()), ident: name.ident.clone(), at }
}

/// The completion of a statement that warned, of `state`, if `warned`.
const fn completed(warned: bool, state: SqlState) -> Completion {
    if warned { Completion::Warning(state) } else { Completion::Success }
}

impl State {
    /// \[EXTENSION\] RULES.md D3030 The statement `s` on a schema object
    /// set, of the cell `cell`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 and SQLSTATE 3F000 if there is no such schema; those of
    /// `asked`, of the grantor's determination, and of each GRANT or
    /// REVOKE it makes.
    pub(super) fn schema_privileges(&mut self, cell: (&str, Option<&str>), s: &SchemaPrivileges) -> Result<Defined> {
        let set = s.set();
        if let Some(schema) = set.scope.schema().filter(|name| !self.catalog.schema_exists(name)) {
            let msg = format!("[EXTENSION] RULES.md D3030: there is no schema {schema}");
            return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME).or_at(set.at));
        }
        let made = match s {
            SchemaPrivileges::Grant(_, p) => self.grant_on_set(cell, set, p),
            SchemaPrivileges::Revoke(_, r) => {
                let a = self.cell_grantor(cell, r.grantor)?;
                let asked = asked(set.kind, r.actions.as_deref())?;
                if set.future { self.revoke_future(&a, set, (r, &asked)) } else { self.revoke_all(&a, set, r) }
            }
        };
        made.or_at(set.at)
    }

    /// GRANT `p` on `set`, of the cell `cell`.
    fn grant_on_set(&mut self, cell: (&str, Option<&str>), set: &ObjectSet, p: &PrivilegeDefinition) -> Result<Defined> {
        let a = self.cell_grantor(cell, p.grantor)?;
        let asked = asked(set.kind, p.actions.as_deref())?;
        let mut defined = if set.future { self.grant_future(&a, set, (p, &asked))? } else { self.grant_all(&a, set, p)? };
        // So no role is created of a grantee's name meanwhile.
        defined.locks.push((super::roles::roles_lock(), LockMode::Shared));
        Ok(defined)
    }

    /// \[EXTENSION\] RULES.md D3032, D3251 What `a` holds of the privileges
    /// on the future objects of `kind` of `scope`, and those of them
    /// grantably. One that grants them of its own right (`wide::rooted`)
    /// holds each, grantably. Anyone else holds those granted it or PUBLIC,
    /// and those of a role applicable for it if it is a role [ISO/IEC
    /// 9075-2:2023 §4.42.4].
    fn future_held(&self, a: &str, scope: &SchemaScope, kind: SchemaObjects) -> (Vec<FutureAction>, Vec<FutureAction>) {
        let who = sole(&*self.catalog, a);
        if wide::rooted(&*self.catalog, self.users.owner(), who, scope) {
            let all = FutureAction::of(kind).to_vec();
            return (all.clone(), all);
        }
        let (mut held, mut grantable) = (Vec::new(), Vec::new());
        for g in self.catalog.future_grants().iter().filter(|g| g.scope == *scope && g.kind == kind && who.holds(g.grantee.as_deref())) {
            if !held.contains(&g.action) {
                held.push(g.action);
            }
            if g.grantable && !grantable.contains(&g.action) {
                grantable.push(g.action);
            }
        }
        (held, grantable)
    }

    /// GRANT `p` ON FUTURE `set` by `a`, of the privileges `asked`. Those
    /// `a` holds grantably are granted each grantee, and the statement
    /// warns of the rest, as SQL-92's GRANT does [ISO/IEC 9075:1992 §11.36
    /// GR14, GR15].
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if `a` neither grants them of its own right nor holds
    /// any privilege on the future objects of the kind, as one that holds
    /// no privilege on an object grants none [§11.36 AR1].
    fn grant_future(&mut self, a: &str, set: &ObjectSet, (p, asked): (&PrivilegeDefinition, &[FutureAction])) -> Result<Defined> {
        let (held, grantable) = self.future_held(a, &set.scope, set.kind);
        if held.is_empty() {
            let why = match &set.scope {
                SchemaScope::Schema(s) => format!("owns schema {s}"),
                SchemaScope::All => "owns the database".to_owned(),
                SchemaScope::OwnedBy(u) => format!("owns the database nor is {u}"),
            };
            let named = future_named(&set.scope, set.kind);
            let msg = format!("[EXTENSION] RULES.md D3032, D3251: {a} neither {why} nor holds a privilege on {named}");
            return Err(SqlError::new(Code::Privilege, msg));
        }
        let granted: Vec<FutureAction> = asked.iter().copied().filter(|x| grantable.contains(x)).collect();
        let warned = if p.actions.is_some() { granted.len() != asked.len() } else { granted.is_empty() };
        let mut all = self.catalog.future_grants().to_vec();
        for grantee in &p.grantees {
            for action in &granted {
                let new = FutureGrant {
                    grantor: a.to_owned(),
                    grantee: grantee.clone(),
                    scope: set.scope.clone(),
                    kind: set.kind,
                    action: *action,
                    grantable: p.grant_option,
                };
                let at = all.iter().position(|g| same_privilege(g, &new) && g.grantor == new.grantor && g.grantee == new.grantee);
                match at.and_then(|at| all.get_mut(at)) {
                    Some(g) => g.grantable |= p.grant_option,
                    None => all.push(new),
                }
            }
        }
        self.put_future(all);
        Ok(Defined { completion: completed(warned, SqlState::PRIVILEGE_NOT_GRANTED), ..Defined::default() })
    }

    /// REVOKE `r` ON FUTURE `set` by `a`, of the privileges `asked`. The
    /// descriptors `a` granted each grantee go, or their grant option
    /// alone, and what that abandons as `standing` finds it. The statement
    /// warns if `a` granted a grantee none of one it names [ISO/IEC
    /// 9075:1992 §11.37 GR8, GR9]. The privileges objects took before stay.
    ///
    /// # Errors
    ///
    /// With RESTRICT, SQLCODE -103 and SQLSTATE 2B000 if it abandons a
    /// privilege on the future objects another granted [§11.37 SR18].
    fn revoke_future(&mut self, a: &str, set: &ObjectSet, (r, asked): (&RevokeStatement, &[FutureAction])) -> Result<Defined> {
        let mut all = self.catalog.future_grants().to_vec();
        let named = |g: &FutureGrant| g.grantor == a && of_set(g, set) && asked.contains(&g.action) && r.grantees.contains(&g.grantee);
        let given =
            |grantee: &Option<String>, action: &FutureAction| all.iter().any(|g| named(g) && g.grantee == *grantee && g.action == *action);
        let warned = !r.grantees.iter().all(|grantee| asked.iter().all(|action| given(grantee, action)));
        if r.grant_option_for {
            all.iter_mut().filter(|g| named(g)).for_each(|g| g.grantable = false);
        } else {
            all.retain(|g| !named(g));
        }
        let stands = standing(&*self.catalog, self.users.owner(), &all);
        if let Some((lost, _)) = all.iter().zip(&stands).find(|(_, s)| !**s)
            && r.behavior == DropBehavior::Restrict
        {
            let msg = format!(
                "[EXTENSION] RULES.md D3034: it abandons a privilege {} granted {} on {}: revoke it with CASCADE",
                lost.grantor,
                lost.grantee.as_deref().unwrap_or(crate::system::PUBLIC),
                future_named(&lost.scope, lost.kind)
            );
            return Err(rule(msg).with_state(SqlState::DEPENDENT_PRIVILEGES));
        }
        self.put_future(all.into_iter().zip(stands).filter(|(_, s)| *s).map(|(g, _)| g).collect());
        Ok(Defined { completion: completed(warned, SqlState::PRIVILEGE_NOT_REVOKED), ..Defined::default() })
    }

    /// `grants`, the privileges on schemas' future objects, recorded, those
    /// of one schema first and each in its order, as an image keeps them
    /// (`catalog/future.rs`).
    pub(super) fn put_future(&mut self, mut grants: Vec<FutureGrant>) {
        grants.sort_by_key(|g| g.scope.schema().is_none());
        let mut catalog = self.catalog.duplicate();
        catalog.set_future_grants(grants);
        self.catalog = Arc::from(catalog);
    }

    /// The objects of the set `set` its schemas hold, in the catalog's
    /// order. A declared local temporary table, and a module's declared
    /// table, are no object of a schema [ISO/IEC 9075:1992 §10.3 SR1].
    fn objects_in(&self, set: &ObjectSet) -> Vec<QualifiedName> {
        let within = |name: &QualifiedName| module_of_schema(&name.auth).is_none() && wide::takes(&*self.catalog, &set.scope, &name.auth);
        match set.kind {
            SchemaObjects::Tables => {
                let declared = |t: &crate::catalog::TableDesc| t.temporary.is_some_and(|t| t.kind == TemporaryKind::Declared);
                self.catalog.tables().into_iter().filter(|t| within(&t.name) && !declared(t)).map(|t| t.name.clone()).collect()
            }
            SchemaObjects::Views => self.catalog.views().into_iter().filter(|v| within(&v.name)).map(|v| v.name.clone()).collect(),
            SchemaObjects::Sequences => self.catalog.sequences().into_iter().filter(|s| within(&s.name)).map(|s| s.name.clone()).collect(),
        }
    }

    /// Whether `a` holds any privilege on the object `name` of `kind`, so a
    /// GRANT or REVOKE of it may name it [ISO/IEC 9075:1992 §11.36 AR1,
    /// §11.37 AR1; ISO/IEC 9075-2:2023 §12.2 AR1].
    fn holds_any(&self, a: &str, kind: SchemaObjects, name: &QualifiedName) -> bool {
        let who = sole(&*self.catalog, a);
        match kind {
            SchemaObjects::Tables | SchemaObjects::Views => !applicable(&*self.catalog, who, name).0.is_empty(),
            SchemaObjects::Sequences => {
                self.catalog.sequence(name).is_some_and(|s| s.usage_of(who, owner_of(&*self.catalog, &name.auth)).0)
            }
        }
    }

    /// Whether a GRANT or REVOKE of `actions` passes over the object
    /// `name`. Of a temporary table the privileges are ALL PRIVILEGES alone
    /// [ISO/IEC 9075:1992 §10.3 SR2], so one is passed over unless
    /// `actions` names every privilege of a table.
    fn passed_over(&self, name: &QualifiedName, actions: Option<&[Action]>) -> bool {
        let Some(list) = actions else { return false };
        let temporary = self.catalog.table(name).is_some_and(|t| t.temporary.is_some());
        temporary && !FutureAction::of(SchemaObjects::Tables).iter().all(|f| list.iter().any(|a| future_action(a).ok() == Some(*f)))
    }

    /// The `<privileges>` a GRANT or REVOKE of `actions` on the object
    /// `name` writes, none for ALL PRIVILEGES, as of a temporary table
    /// (`passed_over`).
    fn set_actions(&self, name: &QualifiedName, actions: Option<&[Action]>) -> Option<Vec<Action>> {
        let temporary = self.catalog.table(name).is_some_and(|t| t.temporary.is_some());
        actions.filter(|_| !temporary).map(<[Action]>::to_vec)
    }

    /// GRANT `p` ON ALL `set` by `a`. Each object of the set is granted as
    /// a GRANT naming it grants it. One on which `a` holds no privilege,
    /// or a temporary table not granted ALL PRIVILEGES, is passed over, and
    /// the statement warns as of a privilege not granted (RULES.md D3035).
    ///
    /// # Errors
    ///
    /// Those of each GRANT.
    fn grant_all(&mut self, a: &str, set: &ObjectSet, p: &PrivilegeDefinition) -> Result<Defined> {
        let mut defined = Defined::default();
        let mut warned = false;
        for name in self.objects_in(set) {
            if self.passed_over(&name, p.actions.as_deref()) || !self.holds_any(a, set.kind, &name) {
                warned = true;
                continue;
            }
            let one =
                PrivilegeDefinition { actions: self.set_actions(&name, p.actions.as_deref()), table: named(&name, set.at), ..p.clone() };
            warned |= matches!(self.grant(a, &name.auth, &one)?.completion, Completion::Warning(_));
            defined.locks.push((name, LockMode::Exclusive));
        }
        defined.completion = completed(warned, SqlState::PRIVILEGE_NOT_GRANTED);
        Ok(defined)
    }

    /// REVOKE `r` ON ALL `set` by `a`. Each object of the set is revoked on
    /// as a REVOKE naming it revokes, with what that abandons. One on which
    /// `a` holds no privilege, so granted none, or a temporary table not
    /// named with ALL PRIVILEGES, is passed over, and the statement warns as
    /// of a privilege not revoked (RULES.md D3035).
    ///
    /// # Errors
    ///
    /// Those of each REVOKE.
    fn revoke_all(&mut self, a: &str, set: &ObjectSet, r: &RevokeStatement) -> Result<Defined> {
        let mut defined = Defined::default();
        let mut warned = false;
        for name in self.objects_in(set) {
            if self.passed_over(&name, r.actions.as_deref()) || !self.holds_any(a, set.kind, &name) {
                warned = true;
                continue;
            }
            let one = RevokeStatement { actions: self.set_actions(&name, r.actions.as_deref()), table: named(&name, set.at), ..r.clone() };
            let made = self.revoke((a, &name.auth), &one)?;
            warned |= matches!(made.completion, Completion::Warning(_));
            defined.dropped.absorb(made.dropped);
            defined.locks.extend(made.locks);
            defined.locks.push((name, LockMode::Exclusive));
        }
        defined.completion = completed(warned, SqlState::PRIVILEGE_NOT_REVOKED);
        Ok(defined)
    }
}
