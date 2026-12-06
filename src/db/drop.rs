//! \[EXTENSION\] Drop statements in a transaction (RULES.md D33). They are
//! DROP SCHEMA [ISO/IEC 9075:1992 §11.2], DROP TABLE \[§11.18\], DROP VIEW
//! \[§11.20\], DROP DOMAIN \[§11.27\] (`db/domains.rs`) and DROP ASSERTION
//! \[§11.35\] (`db/assertions.rs`). From ISO/IEC 9075-2:2023 they are DROP
//! COLLATION, DROP SEQUENCE and DROP TYPE \[§11.44, §11.74, §11.59\]
//! (`db/user_types.rs`). They also include DROP XML SCHEMA
//! (`definitions/xml_schemas.rs`) and DROP XQUERY MODULE
//! (`definitions/xquery_modules.rs`). Each is staged as one change
//! (`Change::Drop`), and made again on the definitions published when it
//! commits, and by recovery.
//!
//! A drop takes an exclusive lock on each name it drops or changes the
//! definitions of. That is the object's, and with CASCADE those of the
//! views and of the tables whose constraints go with it. It is also a
//! schema's own (`QualifiedName::of_schema`). A table or view defined in
//! the schema takes that one shared, so none is defined in a schema as it
//! is dropped. The drop is made on the definitions as they are once it
//! holds every lock.
//!
//! \[EXTENSION\] A schema goes with the views, routines and triggers that
//! map it by XMLMAP (`drop/mapped.rs`).

mod mapped;

use std::sync::Arc;

use super::ddl::{Changed, Dropped};
use super::{Session, State, rule};
use crate::ast::{AlterDomain, AlterDomainAction, DropBehavior, DropObject, TableName};
use crate::binder::qualify;
use crate::catalog::{ConstraintDesc, ConstraintKind, QualifiedName, TemporaryKind, owner_of};
use crate::db::Completion;
use crate::error::{At, Code, Result, SqlError, SqlState, fail};
use crate::log::record::{Change, DropTarget};
use crate::settings::CATALOG_NAME;
use crate::txn::Txn;

impl State {
    /// Drops `object`, with what depends on it if `cascade`. Returns what
    /// it took away.
    ///
    /// # Errors
    ///
    /// As each kind's drop says.
    pub(super) fn drop_object(&mut self, object: &DropTarget, cascade: bool) -> Result<Dropped> {
        let dropped = self.drop_one(object, cascade)?;
        // [EXTENSION] (RULES.md D143) The implicit graph is made again of what is
        // left. (RULES.md D3583) The remarks on what went go too.
        self.refresh_sys_graphs()?;
        self.prune_comments();
        Ok(dropped)
    }

    /// Drops `object`, as `drop_object`.
    fn drop_one(&mut self, object: &DropTarget, cascade: bool) -> Result<Dropped> {
        match object {
            DropTarget::Table(qn) => self.drop_table(qn, cascade),
            DropTarget::View(qn) => self.drop_view(qn, cascade),
            DropTarget::Schema(auth) => self.drop_schema(auth, cascade),
            DropTarget::Domain(qn) => self.drop_domain(qn, cascade),
            DropTarget::Assertion(qn) => self.drop_assertion(qn),
            DropTarget::Collation(qn) => self.drop_collation(qn, cascade),
            DropTarget::Sequence(qn) => self.drop_sequence(qn, cascade),
            DropTarget::Type(qn) => self.drop_user_type(qn, cascade),
            DropTarget::Trigger(qn) => self.drop_trigger(qn),
            DropTarget::Routine(specific) => self.drop_routine(specific, cascade),
            DropTarget::Module(qn) => self.drop_module(qn, cascade),
            DropTarget::Cast(types) => self.drop_cast(&types.0, &types.1, cascade),
            DropTarget::Ordering(qn) => self.drop_ordering(qn, cascade),
            DropTarget::Transform(qn, group) => self.drop_transform(qn, group.as_deref()),
            DropTarget::Graph(qn) => {
                if super::graphs::native::is_sys_graph(qn) {
                    return Err(super::graphs::native::sys_graph_refused(qn));
                }
                self.drop_graph(qn, cascade)
            }
            DropTarget::Model(qn) => self.drop_model(qn, cascade),
            DropTarget::Pipeline(qn) => self.drop_pipeline(qn),
            DropTarget::GraphType(qn) => self.drop_graph_type(qn, cascade),
            DropTarget::GqlGraph(qn) => self.drop_gql_graph(qn, cascade),
            DropTarget::XmlSchema(qn) => self.drop_xml_schema(qn, cascade),
            DropTarget::XQueryModule(qn) => self.drop_xquery_module(qn, cascade),
            DropTarget::Extension(qn) => self.drop_extension(qn, cascade),
        }
    }

    /// [ISO/IEC 9075:1992 §11.18] Drops base table `qn` with its indexes
    /// \[GR2\]. If `cascade`, the views that read it, directly or through
    /// others, go too, and the constraints of other tables that reference
    /// or read it, with the privileges on all of them \[GR1\].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `qn` is not a base table \[SR1, SR2\]. A declared
    /// local temporary table is refused before \[SR3\] (`drop_target`).
    /// Without `cascade`, SQLCODE -103 if a view or a constraint of another
    /// table refers to it \[SR4\].
    pub(super) fn drop_table(&mut self, qn: &QualifiedName, cascade: bool) -> Result<Dropped> {
        if self.catalog.table(qn).is_none() {
            let (what, clause) = if self.catalog.view(qn).is_some() { ("a view, not a base table", "SR2") } else { ("not defined", "SR1") };
            return Err(rule(format!("[ISO/IEC 9075:1992 §11.18 {clause}] {qn} is {what}")));
        }
        // [ISO/IEC 9075-2:2023 §11.31 SR6, GR1] Its subtables go first,
        // after the pipelines whose source or target it is.
        let mut dropped = self.drop_pipelines_of(qn, cascade)?;
        dropped.absorb(self.drop_subtables(qn, cascade)?);
        // [EXTENSION] Its partitions go, which hold its rows (RULES.md D153).
        dropped.absorb(self.drop_partitions(qn, cascade)?);
        dropped.absorb(self.drop_dependents(qn, cascade, "§11.18 SR4")?);
        let mut catalog = self.catalog.duplicate();
        for ix in self.catalog.indexes(qn) {
            catalog.remove_index(&ix.name);
            dropped.indexes.extend(self.indexes.remove(&ix.name));
        }
        catalog.revoke_all(qn);
        catalog.remove_table(qn);
        catalog.partitioning_mut().remove(qn);
        self.drop_history(&mut *catalog, qn, &mut dropped);
        if let Some(base) = self.catalog.table(qn).cloned() {
            self.drop_entries(&mut *catalog, &base, None, &mut dropped);
        }
        let generation = self.generation_of(qn);
        self.retired.entry(qn.clone()).and_modify(|g| *g = (*g).max(generation)).or_insert(generation);
        self.catalog = Arc::from(catalog);
        dropped.storage.extend(self.storage.remove(qn));
        self.placement.remove(qn);
        dropped.names.push(qn.clone());
        Ok(dropped)
    }

    /// [ISO/IEC 9075:1992 §11.20] Drops view `qn`, with the privileges on
    /// it \[GR1, GR2\]. If `cascade`, the views that read it, directly or
    /// through others, go too, and the constraints that read it. Those are
    /// what the privileges revoked from its owner with CASCADE take \[GR1,
    /// §11.37\].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `qn` is not a view \[SR1, SR2\]. Without `cascade`,
    /// SQLCODE -103 if a view or a constraint reads it \[SR3\].
    pub(super) fn drop_view(&mut self, qn: &QualifiedName, cascade: bool) -> Result<Dropped> {
        if self.catalog.view(qn).is_none() {
            let (what, clause) =
                if self.catalog.table(qn).is_some() { ("a base table, not a view", "SR2") } else { ("not defined", "SR1") };
            return Err(rule(format!("[ISO/IEC 9075:1992 §11.20 {clause}] {qn} is {what}")));
        }
        // [ISO/IEC 9075-2:2023 §11.33 SR4, GR1] Its subviews go first.
        let mut dropped = self.drop_subviews(qn, cascade)?;
        dropped.absorb(self.drop_dependents(qn, cascade, "§11.20 SR3")?);
        let mut catalog = self.catalog.duplicate();
        catalog.remove_view(qn);
        catalog.revoke_all(qn);
        self.catalog = Arc::from(catalog);
        dropped.names.push(qn.clone());
        Ok(dropped)
    }

    /// [ISO/IEC 9075-4:2006 draft §9.2 GR1, GR3] Drops the modules `modules`
    /// of a schema dropped, and those whose descriptors name it. Each goes
    /// as DROP MODULE ... CASCADE drops it, skipping those an earlier drop
    /// took.
    ///
    /// # Errors
    ///
    /// As each drop's.
    fn drop_modules_naming(&mut self, modules: &[QualifiedName]) -> Result<Dropped> {
        let mut dropped = Dropped::default();
        for m in modules {
            if self.catalog.module(m).is_some() {
                dropped.absorb(self.drop_module(m, true)?);
            }
        }
        Ok(dropped)
    }

    /// Drops the registered XQuery modules and XML Schemas, collations and
    /// sequence generators of schema `auth`, which nothing of it left
    /// depends on.
    ///
    /// # Errors
    ///
    /// As each kind's drop.
    fn drop_schema_described(&mut self, auth: &str) -> Result<Dropped> {
        let mut dropped = self.drop_schema_xquery_modules(auth)?;
        dropped.absorb(self.drop_schema_xml_schemas(auth)?);
        dropped.absorb(self.drop_schema_collations(auth)?);
        dropped.absorb(self.drop_schema_sequences(auth)?);
        Ok(dropped)
    }

    /// [ISO/IEC 9075:1992 §11.2] Drops schema `auth`. First go its tables,
    /// then its views left, as DROP TABLE and DROP VIEW with CASCADE drop
    /// them \[GR1, GR2\]. Then go its domains, as DROP DOMAIN with CASCADE
    /// does \[GR3\], and its assertions \[GR4\]. Then go its triggers
    /// [ISO/IEC 9075-2:2023 §11.2 GR9] and its routines \[GR10\]. Then go
    /// \[EXTENSION\] its registered XQuery modules and XML Schemas, as DROP
    /// XQUERY MODULE and DROP XML SCHEMA with CASCADE do, and the rest of
    /// what it holds. Last goes the schema \[GR8\].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such schema \[SR2\] (SQLSTATE 3F000).
    /// Without `cascade`, SQLCODE -103 if it holds a table, view, domain,
    /// assertion, collation, sequence generator, user-defined type \[SR3\],
    /// trigger or SQL-invoked routine [ISO/IEC 9075-2:2023 §11.2 SR4j,
    /// SR4l], or \[EXTENSION\] a module, a registered XML Schema or XQuery
    /// module, an embedding, a property graph or a graph type.
    fn drop_schema(&mut self, auth: &str, cascade: bool) -> Result<Dropped> {
        if !self.catalog.schema_exists(auth) {
            let msg = format!("[ISO/IEC 9075:1992 §11.2 SR2] there is no schema {auth}");
            return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME));
        }
        let tables: Vec<QualifiedName> =
            self.catalog.tables().into_iter().filter(|t| t.name.auth == auth).map(|t| t.name.clone()).collect();
        let views: Vec<QualifiedName> = self.catalog.views().into_iter().filter(|v| v.name.auth == auth).map(|v| v.name.clone()).collect();
        let domains: Vec<QualifiedName> =
            self.catalog.domains().into_iter().filter(|d| d.name.auth == auth).map(|d| d.name.clone()).collect();
        let assertions: Vec<QualifiedName> =
            self.catalog.assertions().into_iter().filter(|a| a.name.auth == auth).map(|a| a.name.clone()).collect();
        let collations = self.schema_collations(auth);
        let sequences = self.schema_sequences(auth);
        let types = self.schema_user_types(auth);
        let (triggers, routines) = (self.schema_triggers_of(auth), self.schema_routines_of(auth));
        let (modules, registered) = (self.modules_of_schema(auth), self.schema_registered(auth));
        // [ISO/IEC 9075-4:2006 draft §9.2 SR1] A module of it is named first.
        let held =
            (modules.iter().find(|m| m.auth == auth).or(tables.first()).or(views.first()).or(domains.first()).or(assertions.first()))
                .or(collations.first().or(sequences.first()).or(types.first()))
                .or(triggers.first().or(routines.first()).or(registered.first()));
        if let (Some(first), false) = (held.cloned().or_else(|| self.schema_embeddings(auth).into_iter().next()), cascade) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §11.2 SR3] schema {auth} holds {first}, so it is dropped only with CASCADE")));
        }
        let mut dropped = self.drop_schema_embeddings(auth)?;
        dropped.absorb(self.drop_named_in(auth, cascade)?);
        dropped.absorb(self.drop_mappers(auth, cascade)?);
        dropped.absorb(self.drop_modules_naming(&modules)?);
        // A subtable goes with its supertable, maybe before its own turn.
        for table in &tables {
            if self.catalog.table(table).is_some() {
                dropped.absorb(self.drop_table(table, true)?);
            }
        }
        // Those a table's drop took are gone already.
        for view in views.iter().filter(|v| self.catalog.view(v).is_some()).cloned().collect::<Vec<_>>() {
            dropped.absorb(self.drop_view(&view, true)?);
        }
        // [GR3] Its domains.
        for domain in &domains {
            dropped.absorb(self.drop_domain(domain, true)?);
        }
        // [GR4] Its assertions left.
        for assertion in assertions.iter().filter(|a| self.catalog.assertion(a).is_some()).cloned().collect::<Vec<_>>() {
            dropped.absorb(self.drop_assertion(&assertion)?);
        }
        // [ISO/IEC 9075-2:2023 §11.2 GR9] Its triggers left.
        dropped.absorb(self.drop_triggers(&triggers)?);
        // [ISO/IEC 9075-2:2023 §11.2 GR10] Its routines left.
        dropped.absorb(self.drop_routines(&routines)?);
        dropped.absorb(self.drop_schema_described(auth)?);
        // Its types, once the tables of them are gone.
        dropped.absorb(self.drop_schema_user_types(auth)?);
        let mut catalog = self.catalog.duplicate();
        catalog.remove_schema(auth);
        self.catalog = Arc::from(catalog);
        dropped.names.push(QualifiedName::of_schema(auth));
        Ok(dropped)
    }

    /// \[EXTENSION\] (RULES.md D47) Drops first the schema `auth`'s own
    /// property graphs, as DROP PROPERTY GRAPH ... CASCADE drops them. Then
    /// it drops the constraints named in the schema of tables and domains
    /// of other schemas, as ALTER TABLE and ALTER DOMAIN DROP CONSTRAINT
    /// drop them. A domain constraint's copies go with it.
    ///
    /// # Errors
    ///
    /// Without `cascade`, SQLCODE -103 if there is such a constraint, a
    /// graph or a graph type.
    fn drop_named_in(&mut self, auth: &str, cascade: bool) -> Result<Dropped> {
        let graphs = self.schema_graphs(auth);
        if let (Some(graph), false) = (graphs.first(), cascade) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §11.2 SR3] schema {auth} holds {graph}, so it is dropped only with CASCADE")));
        }
        // [EXTENSION] Its GQL graphs and graph types go first, with their
        // tables. What graphs are left is then asked again.
        let mut dropped = self.drop_schema_gql(auth, cascade)?;
        let left = self.schema_graphs(auth);
        dropped.absorb(self.drop_graphs(&left)?);
        let named = |c: &&ConstraintDesc| c.name.auth == auth && c.domain.is_none();
        let of_tables: Vec<(QualifiedName, QualifiedName)> = (self.catalog.tables().into_iter())
            .filter(|t| t.name.auth != auth)
            .flat_map(|t| t.constraints.iter().filter(named).map(|c| (t.name.clone(), c.name.clone())))
            .collect();
        let of_domains: Vec<(QualifiedName, QualifiedName)> = (self.catalog.domains().into_iter())
            .filter(|d| d.name.auth != auth)
            .flat_map(|d| d.constraints.iter().filter(named).map(|c| (d.name.clone(), c.name.clone())))
            .collect();
        if let (Some((of, c)), false) = (of_tables.first().or(of_domains.first()), cascade) {
            return Err(rule(format!("[EXTENSION] schema {auth} names constraint {c} of {of}, so it is dropped only with CASCADE")));
        }
        let written = |q: &QualifiedName| TableName { auth: Some(q.auth.clone()), ident: q.ident.clone(), at: 0 };
        for (table, c) in &of_tables {
            dropped.absorb(self.drop_constraint((table, &table.auth), &written(c), DropBehavior::Cascade)?);
            dropped.names.push(table.clone());
        }
        for (domain, c) in &of_domains {
            let statement = AlterDomain { name: written(domain), action: AlterDomainAction::DropConstraint(written(c)) };
            dropped.names.extend(self.alter_domain((&domain.auth, 0), &statement)?.locks.into_iter().map(|(name, _)| name));
        }
        Ok(dropped)
    }

    /// Drops what depends on `qn`, a table or view dropped, if `cascade`.
    /// That is the views that read it, directly or through others, with the
    /// privileges on them. It is the constraints of other tables that
    /// reference or read it or them, and the assertions that read it or
    /// them. It is the triggers on them and those whose actions name them,
    /// and likewise the routines and graphs. The names of the views, the
    /// tables changed, the assertions and the triggers are among what it
    /// took away.
    ///
    /// # Errors
    ///
    /// Without `cascade`, SQLCODE -103 if anything depends on `qn`, as the
    /// Syntax Rule `cited` says.
    pub(super) fn drop_dependents(&mut self, qn: &QualifiedName, cascade: bool, cited: &str) -> Result<Dropped> {
        let views = self.views_reading(qn);
        if let (Some(view), false) = (views.first(), cascade) {
            return Err(rule(format!("[ISO/IEC 9075:1992 {cited}] {qn} is read by view {view}, so it is dropped only with CASCADE")));
        }
        let gone: Vec<&QualifiedName> = views.iter().chain([qn]).collect();
        let refers = |kind: &ConstraintKind| match kind {
            ConstraintKind::ForeignKey(fk) => gone.contains(&&fk.table),
            ConstraintKind::Check { reads, .. } => reads.iter().any(|r| gone.contains(&r)),
            ConstraintKind::Connection(k) => k.clauses.iter().any(|(f, t)| gone.contains(&f) || gone.contains(&t)),
            ConstraintKind::NotNull(_) | ConstraintKind::Unique { .. } => false,
        };
        let mut catalog = self.catalog.duplicate();
        let mut dropped = Dropped::default();
        for other in self.catalog.tables().into_iter().filter(|t| t.name != *qn) {
            let Some(rc) = other.constraints.iter().find(|c| refers(&c.kind)) else { continue };
            if !cascade {
                return Err(rule(format!(
                    "[ISO/IEC 9075:1992 {cited}] constraint {} of {} refers to {qn}, so it is dropped only with CASCADE",
                    rc.name, other.name
                )));
            }
            let mut kept = other.clone();
            kept.constraints.retain(|c| !refers(&c.kind));
            kept.refresh_not_null();
            catalog.replace_table(kept);
            dropped.names.push(other.name.clone());
        }
        for view in &views {
            catalog.remove_view(view);
            catalog.revoke_all(view);
        }
        self.catalog = Arc::from(catalog);
        dropped.absorb(self.drop_asserting(&gone, (cascade, cited))?);
        dropped.absorb(self.drop_triggering(&gone, (cascade, self.catalog.table(qn).is_some()))?);
        dropped.absorb(self.drop_routining(&gone, (cascade, self.catalog.table(qn).is_some()))?);
        dropped.absorb(self.drop_graphing(&gone, (cascade, cited))?);
        dropped.names.extend(views);
        Ok(dropped)
    }

    /// The views that read `table`, directly or through other views.
    pub(super) fn views_reading(&self, table: &QualifiedName) -> Vec<QualifiedName> {
        let mut gone = vec![table.clone()];
        let mut views = Vec::new();
        loop {
            let next: Vec<QualifiedName> = self
                .catalog
                .views()
                .into_iter()
                .filter(|v| !views.contains(&v.name) && v.reads.iter().any(|r| gone.contains(r)))
                .map(|v| v.name.clone())
                .collect();
            if next.is_empty() {
                return views;
            }
            gone.extend(next.iter().cloned());
            views.extend(next);
        }
    }
}

impl Session {
    /// [ISO/IEC 9075:1992 §11.2, §11.18, §11.20, §11.27, §11.35] DROP
    /// SCHEMA, TABLE, VIEW, DOMAIN, ASSERTION, COLLATION, SEQUENCE, TYPE or
    /// any other object, in transaction `tx`. With CASCADE, the generated
    /// columns that name a domain, collation or type it drops go first, and
    /// the columns of a type it drops.
    ///
    /// # Errors
    ///
    /// As `drop_target` and each kind's drop.
    pub(super) fn drop_object(&self, st: &Arc<State>, tx: &Txn, object: &DropObject, behavior: DropBehavior) -> Result<Completion> {
        // [EXTENSION] IF EXISTS of a graph or graph type that is not there
        // drops nothing.
        if let DropObject::Graph(name, true) = object
            && st.catalog.graph(&qualify(name, &self.default_schema())).is_none()
        {
            return Ok(Completion::Success);
        }
        if let DropObject::GqlGraph(name, true) = object
            && st.catalog.gql().gql_graph(&qualify(name, &self.default_schema())).is_none()
        {
            return Ok(Completion::Success);
        }
        if let DropObject::GraphType(name, true) = object
            && st.catalog.gql().graph_type(&qualify(name, &self.default_schema())).is_none()
        {
            return Ok(Completion::Success);
        }
        let target = self.drop_target(st, object)?;
        let cascade = behavior == DropBehavior::Cascade;
        // With CASCADE, the generated columns that name what goes are
        // dropped first (`db/generated/named.rs`).
        let lost = if cascade { st.generations_dropped(&target) } else { Vec::new() };
        self.dropping_generations(tx, &lost, || {
            let fresh = if lost.is_empty() { Arc::clone(st) } else { self.definitions(self.db.snapshot()?)? };
            self.drop_reverted(&fresh, tx, &target, cascade).or_at(object.at())
        })
    }

    /// DROP of `target`, with `cascade` or not, in transaction `tx`, on
    /// definitions `st`. The columns of a collation it drops are reverted
    /// first. Then it is made once the locks of all it drops or changes are
    /// held, on the definitions then.
    fn drop_reverted(&self, st: &Arc<State>, tx: &Txn, target: &DropTarget, cascade: bool) -> Result<Completion> {
        let reverting = reverting_of(st, target);
        if !reverting.is_empty() {
            // It is refused before a row is copied. A statement undone takes
            // back its rows, not a table's new definition.
            State::clone(st).drop_object(target, cascade)?;
            for (qn, tables) in reverting {
                // No table of it defined meanwhile (`collations/revert.rs`).
                self.prepare_change(st, tx, &qn)?;
                self.revert_columns(tx, &qn, &tables)?;
            }
        }
        let mut held: Vec<QualifiedName> = Vec::new();
        loop {
            let fresh = self.definitions(self.db.snapshot()?)?;
            let mut next = State::clone(&fresh);
            let dropped = next.drop_object(target, cascade)?;
            let mut wanted: Vec<QualifiedName> = dropped.names.into_iter().filter(|n| !held.contains(n)).collect();
            wanted.sort();
            wanted.dedup();
            if wanted.is_empty() {
                // [EXTENSION] A partition's rows are taken out of the global
                // indexes over them (RULES.md D157).
                if let DropTarget::Table(qn) = target
                    && fresh.catalog.partitioning().of(qn).is_some()
                {
                    fresh.unindex_partitions(tx, qn)?;
                }
                let change = Change::Drop { object: target.clone(), cascade };
                self.stage(&fresh, tx, Changed { next: Arc::new(next), change, made: None })?;
                return Ok(Completion::Success);
            }
            for name in wanted {
                self.prepare_change(&fresh, tx, &name)?;
                held.push(name);
            }
        }
    }

    /// What `object` names, its names qualified by the default schema, if
    /// this session's authorization identifier owns its schema.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if it does not \[§11.2 AR1, §11.18 AR1, §11.20 AR1,
    /// §11.27 AR1, §11.35 AR1\]. SQLCODE -103 if a schema is named in
    /// another catalog \[§11.2 SR2\], or a table is a declared local
    /// temporary table \[§11.18 SR3\].
    fn drop_target(&self, st: &State, object: &DropObject) -> Result<DropTarget> {
        match object {
            DropObject::Table(table) => {
                let qn = self.owned(st, table, "ISO/IEC 9075:1992 §11.18 AR1")?;
                // [§11.18 SR3] Asked of the session's definitions, which hold
                // its declared tables, as the published ones do not.
                if st.catalog.table(&qn).is_some_and(|t| t.temporary.is_some_and(|t| t.kind == TemporaryKind::Declared)) {
                    let msg = format!("[ISO/IEC 9075:1992 §11.18 SR3] {qn} is a declared local temporary table: it goes with the session");
                    return Err(rule(msg).or_at(table.at));
                }
                Ok(DropTarget::Table(qn))
            }
            DropObject::View(view) => Ok(DropTarget::View(self.owned(st, view, "ISO/IEC 9075:1992 §11.20 AR1")?)),
            DropObject::Domain(domain) => Ok(DropTarget::Domain(self.owned(st, domain, "ISO/IEC 9075:1992 §11.27 AR1")?)),
            DropObject::Assertion(assertion) => Ok(DropTarget::Assertion(self.owned(st, assertion, "ISO/IEC 9075:1992 §11.35 AR1")?)),
            DropObject::Collation(collation) => Ok(DropTarget::Collation(self.owned(st, collation, "ISO/IEC 9075-2:2023 §11.44 AR1")?)),
            DropObject::Sequence(sequence) => Ok(DropTarget::Sequence(self.owned(st, sequence, "ISO/IEC 9075-2:2023 §11.74 AR1")?)),
            DropObject::Type(name) => Ok(DropTarget::Type(self.owned(st, name, "ISO/IEC 9075-2:2023 §11.59 AR1")?)),
            DropObject::Trigger(name) => Ok(DropTarget::Trigger(self.owned(st, name, "ISO/IEC 9075-2:2023 §11.50 AR1")?)),
            DropObject::Routine(designator) => self.routine_target(st, designator),
            DropObject::Module(name) => Ok(DropTarget::Module(self.owned(st, name, "ISO/IEC 9075-4:2006 draft §9.22 AR1")?)),
            DropObject::Cast(..) | DropObject::Ordering(_) | DropObject::Transform(..) => self.type_drop_target(st, object),
            DropObject::Graph(name, _) => {
                let qn = self.owned(st, name, "EXTENSION")?;
                if st.catalog.gql().gql_graph(&qn).is_some() {
                    return Err(rule(format!("[EXTENSION] {qn} is a GQL graph, which DROP GRAPH drops with its tables")).or_at(name.at));
                }
                Ok(DropTarget::Graph(qn))
            }
            DropObject::Vector(kind, name) => Ok(super::embedding::drop_target(*kind, self.owned(st, name, "EXTENSION")?)),
            DropObject::GraphType(name, _) => Ok(DropTarget::GraphType(self.owned(st, name, "EXTENSION")?)),
            DropObject::GqlGraph(name, _) => Ok(DropTarget::GqlGraph(self.owned(st, name, "EXTENSION")?)),
            DropObject::XmlSchema(name) => self.xml_schema_target(st, name),
            // [EXTENSION] Owned as a collation is [ISO/IEC 9075-2:2023 §11.44 AR1].
            DropObject::XQueryModule(name) => Ok(DropTarget::XQueryModule(self.owned(st, name, "EXTENSION")?)),
            DropObject::Extension(name, at) => self.extension_drop_target(name, *at),
            DropObject::Schema { catalog, name, at } => {
                let ours = st.settings.get(CATALOG_NAME).to_string();
                if let Some(other) = catalog.as_ref().filter(|c| **c != ours.trim_end()) {
                    let msg = format!("[ISO/IEC 9075:1992 §11.2 SR2] the one catalog is {}, not {other}", ours.trim_end());
                    return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME).or_at(*at));
                }
                // [SR2] The schema must be there before its owner is asked.
                if st.catalog.schema_exists(name) && !self.owns_schema(st, name) {
                    let msg = format!(
                        "[ISO/IEC 9075:1992 §11.2 AR1] schema {name} is owned by {}, not {}",
                        owner_of(&*st.catalog, name),
                        self.auth()
                    );
                    return Err(SqlError::new(Code::Privilege, msg).or_at(*at));
                }
                Ok(DropTarget::Schema(name.clone()))
            }
        }
    }

    /// \[EXTENSION\] The registered XML Schema `name` names, qualified by
    /// the default schema, if this session's authorization identifier owns
    /// its schema, as of a collation [ISO/IEC 9075-2:2023 §11.44 AR1].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is permanently registered [ISO/IEC 9075-14:2006
    /// draft §4.2.6]. SQLCODE -104 if the session does not own its schema.
    fn xml_schema_target(&self, st: &State, name: &TableName) -> Result<DropTarget> {
        let qn = qualify(name, &self.default_schema());
        if crate::catalog::xml_schemas::permanent(&qn).is_some() {
            let msg = format!("[EXTENSION] [ISO/IEC 9075-14:2006 draft §4.2.6] {qn} is permanently registered: it is never dropped");
            return Err(rule(msg).or_at(name.at));
        }
        Ok(DropTarget::XmlSchema(self.owned(st, name, "EXTENSION")?))
    }

    /// `name`, qualified by the default schema, if this session's
    /// authorization identifier owns its schema, as the Access Rule
    /// `cited` says.
    fn owned(&self, st: &State, name: &TableName, cited: &str) -> Result<QualifiedName> {
        let qn = qualify(name, &self.default_schema());
        if !self.owns_schema(st, &qn.auth) {
            return fail(Code::Privilege, format!("[{cited}] {qn} is in a schema {} does not own", self.auth())).or_at(name.at);
        }
        Ok(qn)
    }
}

/// The collations whose columns DROP of `target` reverts, in `st`, each
/// with the tables of its columns that revert.
fn reverting_of(st: &State, target: &DropTarget) -> Vec<(QualifiedName, Vec<QualifiedName>)> {
    match target {
        DropTarget::Collation(qn) => vec![(qn.clone(), st.tables_of_collation(qn, None))],
        // [§11.2 GR5] Its own tables go, those of other schemas revert.
        DropTarget::Schema(auth) => {
            st.schema_collations(auth).into_iter().map(|qn| (qn.clone(), st.tables_of_collation(&qn, Some(auth)))).collect()
        }
        DropTarget::Table(_)
        | DropTarget::View(_)
        | DropTarget::Domain(_)
        | DropTarget::Assertion(_)
        | DropTarget::Sequence(_)
        | DropTarget::Type(_)
        | DropTarget::Trigger(_)
        | DropTarget::Routine(_)
        | DropTarget::Module(_)
        | DropTarget::Cast(_)
        | DropTarget::Ordering(_)
        | DropTarget::XmlSchema(_)
        | DropTarget::XQueryModule(_)
        | DropTarget::Transform(..)
        | DropTarget::Graph(_)
        | DropTarget::Model(_)
        | DropTarget::Extension(_)
        | DropTarget::Pipeline(_)
        | DropTarget::GraphType(_)
        | DropTarget::GqlGraph(_) => Vec::new(),
    }
}
