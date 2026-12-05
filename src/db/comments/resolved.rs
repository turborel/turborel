//! \[EXTENSION\] The object a `<commented object>` names (RULES.md D3581),
//! found in the definitions: what its remark is kept under, who may set it
//! (RULES.md D3584), and the name its statement locks.

use super::{Commented, Right};
use crate::ast::{CommentObject, PrivilegeObject, RoutineDesignator, TableName};
use crate::binder::qualify;
use crate::catalog::{Catalog, CommentKey, CommentKind, QualifiedName, TemporaryKind};
use crate::db::{State, rule};
use crate::error::{At, Code, Result, SqlError, SqlState};
use crate::settings::CATALOG_NAME;

/// \[DESIGN\] The name a remark on a user or on the database locks, as
/// neither has a name lock of its own. It is no object's, because its
/// schema's name begins with a space.
fn remarks_lock() -> QualifiedName {
    QualifiedName { auth: " REMARKS".to_owned(), ident: "REMARKS".to_owned() }
}

/// The refusal of an object of `kind` named `name` that is not there.
fn no_object(kind: CommentKind, name: impl std::fmt::Display) -> SqlError {
    rule(format!("[EXTENSION] there is no {} {name}", kind.object_type().to_lowercase()))
}

/// Whether `catalog` holds the object of `kind`, an object of a schema
/// that is not a table's part nor a routine's, named `name`.
pub(super) fn schema_object_exists(catalog: &dyn Catalog, kind: CommentKind, name: &QualifiedName) -> bool {
    match kind {
        CommentKind::Assertion => catalog.assertion(name).is_some(),
        CommentKind::Domain => catalog.domain(name).is_some(),
        CommentKind::Collation => catalog.collation(name).is_some(),
        CommentKind::Sequence => catalog.sequence(name).is_some(),
        CommentKind::Type => catalog.user_type(name).is_some() || catalog.structured_type(name).is_some(),
        CommentKind::Routine => catalog.routine(name).is_some(),
        CommentKind::Trigger => catalog.trigger(name).is_some(),
        CommentKind::Module => catalog.module(name).is_some(),
        CommentKind::PropertyGraph => catalog.graph(name).is_some(),
        CommentKind::GraphType => catalog.gql().graph_type(name).is_some(),
        CommentKind::GqlGraph => catalog.gql().gql_graph(name).is_some(),
        CommentKind::Model => catalog.embeddings().model(name).is_some(),
        CommentKind::Pipeline => catalog.embeddings().pipeline(name).is_some(),
        CommentKind::XmlSchema => catalog.xml_schema(name).is_some(),
        CommentKind::XQueryModule => catalog.xquery_module(name).is_some(),
        CommentKind::Schema
        | CommentKind::Table
        | CommentKind::Column
        | CommentKind::TableConstraint
        | CommentKind::DomainConstraint
        | CommentKind::Index
        | CommentKind::Extension
        | CommentKind::Role
        | CommentKind::User
        | CommentKind::Database => false,
    }
}

impl State {
    /// The object `object` names, its names of schema objects written
    /// without a schema in `schema`, a routine's types as `auth` names
    /// them.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is not there, a schema is named in another
    /// catalog (SQLSTATE 3F000), or a table is a declared local temporary
    /// table.
    pub(in crate::db) fn commented(&self, (auth, schema): (&str, &str), object: &CommentObject) -> Result<Commented> {
        match object {
            CommentObject::Schema { catalog, name, .. } => self.commented_schema(catalog.as_deref(), name),
            CommentObject::Table(t) => self.commented_table(qualify(t, schema), None),
            CommentObject::View(v) => {
                let qn = qualify(v, schema);
                if self.catalog.view(&qn).is_none() {
                    return Err(rule(format!("[EXTENSION] there is no view {qn}")).or_at(v.at));
                }
                self.commented_table(qn, None)
            }
            CommentObject::Column(t, column) => self.commented_table(qualify(t, schema), Some(column)),
            CommentObject::TableConstraint(k, t) => self.commented_constraint(qualify(t, schema), k),
            CommentObject::DomainConstraint(k, d) => self.commented_domain_constraint(qualify(d, schema), k),
            CommentObject::Routine(d) => self.commented_routine((auth, schema), d),
            CommentObject::Index(name, _) => self.commented_identified(CommentKind::Index, name),
            CommentObject::Extension(name, _) => self.commented_identified(CommentKind::Extension, name),
            CommentObject::Role(name, _) => self.commented_identified(CommentKind::Role, name),
            // Whether the user is there is asked with the right to it, as no
            // lock holds it there until commit (`State::prune_comments`).
            CommentObject::User(name, _) => {
                let (key, right) = (CommentKey::unqualified(CommentKind::User, name), Right::User(name.clone()));
                Ok(Commented { key, right, lock: remarks_lock() })
            }
            CommentObject::Database(name, _) => self.commented_database(name),
            CommentObject::Assertion(n) => self.commented_object(CommentKind::Assertion, qualify(n, schema)).or_at(n.at),
            CommentObject::Domain(n) => self.commented_object(CommentKind::Domain, qualify(n, schema)).or_at(n.at),
            CommentObject::Collation(n) => self.commented_object(CommentKind::Collation, qualify(n, schema)).or_at(n.at),
            CommentObject::Sequence(n) => self.commented_object(CommentKind::Sequence, qualify(n, schema)).or_at(n.at),
            CommentObject::Type(n) => self.commented_object(CommentKind::Type, qualify(n, schema)).or_at(n.at),
            CommentObject::Trigger(n) => self.commented_object(CommentKind::Trigger, qualify(n, schema)).or_at(n.at),
            CommentObject::Module(n) => self.commented_object(CommentKind::Module, qualify(n, schema)).or_at(n.at),
            CommentObject::PropertyGraph(n)
            | CommentObject::GraphType(n)
            | CommentObject::GqlGraph(n)
            | CommentObject::Model(n)
            | CommentObject::Pipeline(n)
            | CommentObject::XmlSchema(n)
            | CommentObject::XQueryModule(n) => self.commented_object(other_kind(object), qualify(n, schema)).or_at(n.at),
        }
    }

    /// The index, extension or role named `name`, of the kind `kind`.
    fn commented_identified(&self, kind: CommentKind, name: &str) -> Result<Commented> {
        let key = CommentKey::unqualified(kind, name);
        if kind == CommentKind::Index {
            let ix = self.catalog.index(name).ok_or_else(|| no_object(kind, name))?;
            return Ok(Commented { key, right: Right::Schema(ix.table.auth.clone()), lock: ix.table.clone() });
        }
        if kind == CommentKind::Extension {
            if !self.catalog.extensions().iter().any(|e| e.name == name) {
                return Err(no_object(kind, name));
            }
            return Ok(Commented { key, right: Right::Owner, lock: crate::db::extensions::extension_lock(name) });
        }
        if !self.catalog.roles().is_role(name) {
            return Err(no_object(kind, name));
        }
        Ok(Commented { key, right: Right::Role(name.to_owned()), lock: crate::db::roles::roles_lock() })
    }

    /// The object of `kind` named `qn`, of its schema's owner.
    fn commented_object(&self, kind: CommentKind, qn: QualifiedName) -> Result<Commented> {
        if !schema_object_exists(&*self.catalog, kind, &qn) {
            return Err(no_object(kind, &qn));
        }
        Ok(Commented { right: Right::Schema(qn.auth.clone()), lock: qn.clone(), key: CommentKey::of(kind, qn) })
    }

    /// The schema `name`, of the catalog `catalog` if written.
    fn commented_schema(&self, catalog: Option<&str>, name: &str) -> Result<Commented> {
        let ours = self.settings.get(CATALOG_NAME).to_string();
        if let Some(other) = catalog.filter(|c| *c != ours.trim_end()) {
            let msg = format!("[EXTENSION] the one catalog is {}, not {other}", ours.trim_end());
            return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME));
        }
        if !self.catalog.schema_exists(name) {
            return Err(no_object(CommentKind::Schema, name).with_state(SqlState::INVALID_SCHEMA_NAME));
        }
        let key = CommentKey::of(CommentKind::Schema, QualifiedName::of_schema(name));
        Ok(Commented { key, right: Right::Schema(name.to_owned()), lock: QualifiedName::of_schema(name) })
    }

    /// The table or view `qn`, or its column `column` if one is named.
    fn commented_table(&self, qn: QualifiedName, column: Option<&String>) -> Result<Commented> {
        let declared = self.catalog.table(&qn).is_some_and(|t| t.temporary.is_some_and(|t| t.kind == TemporaryKind::Declared));
        if declared {
            return Err(rule(format!("[EXTENSION] {qn} is a declared local temporary table, which takes no remark")));
        }
        let columns = match (self.catalog.table(&qn), self.catalog.view(&qn)) {
            (Some(t), _) => &t.columns,
            (None, Some(v)) => &v.columns,
            (None, None) => return Err(no_object(CommentKind::Table, &qn)),
        };
        let right = Right::Schema(qn.auth.clone());
        let Some(column) = column else { return Ok(Commented { key: CommentKey::of(CommentKind::Table, qn.clone()), right, lock: qn }) };
        if !columns.iter().any(|c| c.name == *column) {
            return Err(no_object(CommentKind::Column, format!("{column} of {qn}")));
        }
        let key = CommentKey { kind: CommentKind::Column, name: qn.clone(), part: column.clone() };
        Ok(Commented { key, right, lock: qn })
    }

    /// The constraint `k` of the base table `qn`.
    fn commented_constraint(&self, qn: QualifiedName, k: &TableName) -> Result<Commented> {
        let named = qualify(k, &qn.auth);
        let desc = self.catalog.table(&qn).ok_or_else(|| no_object(CommentKind::Table, &qn))?;
        if !desc.constraints.iter().any(|c| c.name == named) {
            return Err(no_object(CommentKind::TableConstraint, format!("{named} of {qn}")).or_at(k.at));
        }
        let key = CommentKey { kind: CommentKind::TableConstraint, name: qn.clone(), part: named.ident };
        Ok(Commented { key, right: Right::Schema(qn.auth.clone()), lock: qn })
    }

    /// The constraint `k` of the domain `qn`.
    fn commented_domain_constraint(&self, qn: QualifiedName, k: &TableName) -> Result<Commented> {
        let named = qualify(k, &qn.auth);
        let desc = self.catalog.domain(&qn).ok_or_else(|| no_object(CommentKind::Domain, &qn))?;
        if !desc.constraints.iter().any(|c| c.name == named) {
            return Err(no_object(CommentKind::DomainConstraint, format!("{named} of {qn}")).or_at(k.at));
        }
        let key = CommentKey { kind: CommentKind::DomainConstraint, name: qn.clone(), part: named.ident };
        Ok(Commented { key, right: Right::Schema(qn.auth.clone()), lock: qn })
    }

    /// [ISO/IEC 9075-2:2023 §10.6] The routine `d` designates, as DROP
    /// finds it, by its specific name.
    fn commented_routine(&self, (auth, schema): (&str, &str), d: &RoutineDesignator) -> Result<Commented> {
        let object = if d.specific { PrivilegeObject::SpecificRoutine(d.routine_type) } else { PrivilegeObject::Routine(d.routine_type) };
        let named = (&d.name, object, d.parameters.as_deref(), None);
        let found = match &d.udt {
            Some(udt) => self.method_designated((auth, schema), named, udt)?,
            None => self.sql_routine_named((auth, schema), named)?,
        };
        let desc = found.ok_or_else(|| no_object(CommentKind::Routine, qualify(&d.name, schema)).or_at(d.name.at))?;
        let specific = desc.specific;
        let right = Right::Schema(specific.auth.clone());
        Ok(Commented { key: CommentKey::of(CommentKind::Routine, specific.clone()), right, lock: specific })
    }

    /// The database, named by its catalog's name `name` (CATALOG.NAME), as
    /// INFORMATION_SCHEMA_CATALOG_NAME shows it.
    fn commented_database(&self, name: &str) -> Result<Commented> {
        let ours = self.settings.get(CATALOG_NAME).to_string();
        if name != ours.trim_end() {
            return Err(rule(format!("[EXTENSION] the database's catalog is {}, not {name}", ours.trim_end())));
        }
        let key = CommentKey::of(CommentKind::Database, QualifiedName { auth: String::new(), ident: String::new() });
        Ok(Commented { key, right: Right::Owner, lock: remarks_lock() })
    }
}

/// The kind of `object`, one of those `State::commented` finds alike.
fn other_kind(object: &CommentObject) -> CommentKind {
    match object {
        CommentObject::PropertyGraph(_) => CommentKind::PropertyGraph,
        CommentObject::GraphType(_) => CommentKind::GraphType,
        CommentObject::GqlGraph(_) => CommentKind::GqlGraph,
        CommentObject::Model(_) => CommentKind::Model,
        CommentObject::Pipeline(_) => CommentKind::Pipeline,
        CommentObject::XmlSchema(_) => CommentKind::XmlSchema,
        CommentObject::XQueryModule(_) => CommentKind::XQueryModule,
        CommentObject::Schema { .. }
        | CommentObject::Table(_)
        | CommentObject::View(_)
        | CommentObject::Column(..)
        | CommentObject::TableConstraint(..)
        | CommentObject::DomainConstraint(..)
        | CommentObject::Assertion(_)
        | CommentObject::Domain(_)
        | CommentObject::Collation(_)
        | CommentObject::Sequence(_)
        | CommentObject::Type(_)
        | CommentObject::Routine(_)
        | CommentObject::Trigger(_)
        | CommentObject::Module(_)
        | CommentObject::Index(..)
        | CommentObject::Extension(..)
        | CommentObject::Role(..)
        | CommentObject::User(..)
        | CommentObject::Database(..) => CommentKind::Database,
    }
}
