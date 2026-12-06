//! \[EXTENSION\] Declared local temporary tables [ISO/IEC 9075:1992 §13.11].
//! They are a session's own, named MODULE.T, in no schema of the catalog.
//!
//! A session is a module. So the definitions its statements see hold its
//! declared tables in a schema MODULE of their own, owned by the session's
//! authorization identifier, which holds every privilege on them \[GR3\].
//! Each has an instance, as every temporary table does
//! (`db/temporary.rs`). No other session sees them, the log keeps nothing
//! of them, and they go with the session \[GR4\]. They are in no view of
//! the Information Schema \[GR5\] (`State::without_declared`).

use std::slice;
use std::sync::{Arc, Weak};

use super::constraints::Within;
use super::schema::constraint_index_name;
use super::{Completion, Session, State, rule};
use crate::ast::{PrivilegeDefinition, PrivilegeObject, RevokeStatement, SchemaStatement, TableDefinition};
use crate::catalog::{Catalog, IndexDesc, QualifiedName, TableDesc, TemporaryKind, module_of_schema};
use crate::error::{At, Result};
use crate::lexer::kw;
use crate::sync::lock_builtin;

impl Session {
    /// [ISO/IEC 9075:1992 §13.11] DECLARE LOCAL TEMPORARY TABLE `t`, on the
    /// definitions `st`. The table is declared for the rest of the session.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if the session declared a table of its name already
    /// \[SR1\], or for a rule its definition breaks \[§11.3 to §11.9\].
    /// SQLCODE -104 for a privilege it lacks.
    pub(super) fn declare_table(&self, st: &Arc<State>, t: &TableDefinition) -> Result<Completion> {
        let qn = QualifiedName { auth: kw::MODULE.to_owned(), ident: t.name.ident.clone() };
        if st.catalog.table(&qn).is_some() {
            return Err(rule(format!("[ISO/IEC 9075:1992 §13.11 SR1] {qn} is declared already")));
        }
        let mut next = State::clone(st);
        // [§5.4 SR6, SR8b] Its names without a schema are of the session's
        // default schema. MODULE.T names a declared table.
        let names = self.default_schema();
        let zone = self.now.get().zone;
        let (mut desc, pending) = next.describe_table((kw::MODULE, &self.auth(), &names, zone, Within::Declared), t, &[], &[])?;
        // [DESIGN] RULES.md D63. An identity column gets a generator of an
        // epoch no record replays, as no record replays the table.
        next.give_epochs(&mut desc, &mut super::sequences::Epochs::fresh())?;
        let mut staged = next.catalog.duplicate();
        in_module(&mut *staged, &self.auth(), vec![desc.clone()]);
        next.catalog = Arc::from(staged);
        next.complete_tables(&names, slice::from_mut(&mut desc), slice::from_ref(&pending))?;
        let indexes = indexes_of(&desc, st.constraint_method());
        let mut declared = lock_builtin(&self.temporaries.declared);
        declared.tables.push((desc, indexes));
        declared.made = None;
        Ok(Completion::Success)
    }

    /// Checks the rules about declared tables that `statement` could break.
    /// They are checked on `st`, the definitions with the session's
    /// declared tables, before it is made on the published ones, which have
    /// none. No privilege is granted or revoked on one [ISO/IEC 9075:1992
    /// §10.3 SR1], no view names one \[§11.19 SR5\], and a table refers to
    /// one only as SQL-92 lets it \[§11.8 SR4, §11.9 SR3\]. `object` is what
    /// it is of, its names of schema `schema`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 for a rule it breaks, or another of the view's or the
    /// table's.
    pub(super) fn refuse_declared(&self, st: &State, statement: &SchemaStatement, (object, schema): (&QualifiedName, &str)) -> Result<()> {
        if lock_builtin(&self.temporaries.declared).tables.is_empty() {
            return Ok(());
        }
        match statement {
            // Of a table or view alone: a domain's, a character set's and the
            // rest name no table.
            SchemaStatement::Grant(PrivilegeDefinition { table, object: PrivilegeObject::Table, .. })
            | SchemaStatement::Revoke(RevokeStatement { table, object: PrivilegeObject::Table, .. }) => {
                st.object(object).map(|_| ()).or_at(table.at)
            }
            SchemaStatement::View(v) => st.describe_view((&object.auth, schema), v).map(|_| ()).or_at(v.name.at),
            // [§11.8 SR4, §11.9 SR3] Which tables its constraints refer to.
            SchemaStatement::Table(t) => State::clone(st).table_described((schema, self.now.get().zone), t, None).map(|_| ()),
            SchemaStatement::Domain(_)
            | SchemaStatement::Assertion(_)
            | SchemaStatement::AlterDomain(_)
            | SchemaStatement::Collation(_)
            | SchemaStatement::Sequence(_)
            | SchemaStatement::AlterSequence(_)
            | SchemaStatement::Type(_)
            | SchemaStatement::AlterType(_)
            | SchemaStatement::Method(_)
            | SchemaStatement::Cast(_)
            | SchemaStatement::Ordering(_)
            | SchemaStatement::Transform(_)
            | SchemaStatement::AlterTransform(_)
            | SchemaStatement::Trigger(_)
            | SchemaStatement::Routine(_)
            | SchemaStatement::Module(_)
            | SchemaStatement::Graph(_)
            | SchemaStatement::GraphType(_)
            | SchemaStatement::GqlGraph(_)
            | SchemaStatement::AlterGraph(_)
            | SchemaStatement::Vector(_)
            | SchemaStatement::Extension(_)
            | SchemaStatement::XmlSchema(_)
            | SchemaStatement::XQueryModule(_)
            | SchemaStatement::AlterXQueryModule(_)
            | SchemaStatement::SchemaPrivileges(_)
            | SchemaStatement::Comment(_)
            | SchemaStatement::Grant(_)
            | SchemaStatement::Revoke(_)
            | SchemaStatement::Role(_) => Ok(()),
        }
    }

    /// `st`, with the session's declared local temporary tables in its
    /// schema MODULE. The catalog made with them the call before is reused
    /// if it was made of the same catalog for the same authorization
    /// identifier, so a plan kept by the catalog's identity holds (RULES.md
    /// D45).
    pub(super) fn with_declared(&self, st: Arc<State>) -> Arc<State> {
        let mut declared = lock_builtin(&self.temporaries.declared);
        if declared.tables.is_empty() {
            return st;
        }
        let auth = self.auth().clone();
        let under = Arc::downgrade(&st.catalog);
        let made = declared.made.as_ref().filter(|m| Weak::ptr_eq(&m.under, &under) && m.auth == auth).map(|m| Arc::clone(&m.catalog));
        let catalog = made.unwrap_or_else(|| {
            let mut catalog = st.catalog.duplicate();
            in_module(&mut *catalog, &auth, declared.tables.iter().map(|(desc, _)| desc.clone()).collect());
            for (_, indexes) in &declared.tables {
                indexes.iter().cloned().for_each(|ix| catalog.add_index(ix));
            }
            let catalog: Arc<dyn Catalog> = Arc::from(catalog);
            declared.made = Some(Made { under, auth, catalog: Arc::clone(&catalog) });
            catalog
        });
        let mut copy = State::clone(&st);
        copy.catalog = catalog;
        Arc::new(copy)
    }
}

/// \[DESIGN\] A session's declared local temporary tables, each with its
/// indexes, and the catalog last made with them.
#[derive(Default)]
pub(super) struct Declared {
    tables: Vec<(TableDesc, Vec<IndexDesc>)>,
    made: Option<Made>,
}

/// A catalog made with a session's declared tables (`with_declared`). It is
/// made of the catalog `under`, whose allocation the `Weak` keeps so no
/// other catalog takes its address, with its schema MODULE owned by `auth`.
struct Made {
    under: Weak<dyn Catalog>,
    auth: String,
    catalog: Arc<dyn Catalog>,
}

/// The schema MODULE of `catalog`, owned by `auth`, with `tables` in it.
fn in_module(catalog: &mut dyn Catalog, auth: &str, tables: Vec<TableDesc>) {
    if catalog.schema_exists(kw::MODULE) {
        for t in tables {
            catalog.add_table(t);
        }
    } else {
        catalog.create_schema(kw::MODULE, auth, tables);
    }
}

/// The indexes of the UNIQUE constraints of `desc`, of `method`, named as a
/// persistent table's are (`constraint_index_name`).
fn indexes_of(desc: &TableDesc, method: &str) -> Vec<IndexDesc> {
    (1..)
        .zip(desc.unique())
        .map(|(k, columns)| IndexDesc {
            name: constraint_index_name(&desc.name, k),
            table: desc.name.clone(),
            nulls: desc.nulls_not_distinct(&columns),
            expressions: Vec::new(),
            columns,
            method: method.to_owned(),
            unique: true,
            options: Vec::new(),
            collations: Vec::new(),
        })
        .collect()
}

impl State {
    /// These definitions without the declared local temporary tables, the
    /// session's and those of SQL-server modules, as the Information Schema
    /// shows them [ISO/IEC 9075:1992 §13.11 GR5; ISO/IEC 9075-4:2006 draft
    /// §12.8]. It is `None` if they have none.
    pub(crate) fn without_declared(&self) -> Option<State> {
        if !self.catalog.temporary_tables().iter().any(|t| t.temporary.is_some_and(|t| t.kind == TemporaryKind::Declared)) {
            return None;
        }
        let mut catalog = self.catalog.duplicate();
        let declared = |t: &&TableDesc| t.name.auth == kw::MODULE || module_of_schema(&t.name.auth).is_some();
        for desc in self.catalog.tables().into_iter().filter(declared) {
            self.catalog.indexes(&desc.name).iter().for_each(|ix| catalog.remove_index(&ix.name));
            catalog.revoke_all(&desc.name);
            catalog.remove_table(&desc.name);
        }
        catalog.remove_schema(kw::MODULE);
        let mut shown = State::clone(self);
        shown.catalog = Arc::from(catalog);
        Some(shown)
    }
}
