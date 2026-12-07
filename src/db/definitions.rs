//! \[EXTENSION\] SQL-schema statements outside a `<schema definition>`
//! [ISO/IEC 9075:1992 §20.1], in a transaction (RULES.md D33, D47). They
//! are CREATE TABLE \[§11.3\], CREATE VIEW \[§11.19\], CREATE and ALTER
//! DOMAIN \[§11.21, §11.22\] (`db/domains.rs`), CREATE ASSERTION \[§11.34\]
//! (`db/assertions.rs`), GRANT \[§11.36\] and REVOKE \[§11.37\]
//! (`db/revoke.rs`). From ISO/IEC 9075-2:2023 they are CREATE COLLATION
//! (`db/collations.rs`), CREATE and ALTER SEQUENCE (`db/sequences.rs`).
//! Also CREATE XML SCHEMA, CREATE and ALTER XQUERY MODULE and COMMENT ON
//! (`definitions/xml_schemas.rs`, `xquery_modules.rs`, `db/comments.rs`).
//!
//! An object is defined by the owner of its schema. Its own name, and the
//! names in it written without a schema, are qualified by the session's
//! default schema \[§5.4 SR8b\]. Its stored texts keep those, so they are
//! read again with the names they were written with. Each statement takes
//! an exclusive lock on the name it defines, grants or revokes on. It takes
//! shared locks on the tables it reads and, defining, on its schema. It is
//! made on the definitions as they are once it holds them, so one that
//! waited sees what the other did. Its change is logged as its text, with
//! the CURRENT_TIMESTAMP it ran at, and made again from it at commit
//! (`Change::Defined`). What it makes is stamped with that instant, not
//! the clock's then [ISO/IEC 9075-2:2023 §11.60 GR5].

pub(super) mod xml_schemas;
pub(super) mod xquery_modules;

use std::mem;
use std::sync::Arc;

use super::alter::Made;
use super::collations::is_made;
use super::constraints::Within;
use super::contents::contents_read;
use super::ddl::{Changed, Dropped, validate_rows};
use super::sequences::Epochs;
use super::{Completion, Session, State, api, long_texts, rule};
use crate::ast::{
    DropBehavior, PrivilegeDefinition, PrivilegeObject, SchemaObjects, SchemaStatement, SqlStatement, TableDefinition, TableName,
    ViewDefinition,
};
use crate::binder::{making_typed, making_typed_now, qualify};
use crate::catalog::{ConstraintKind, QualifiedName, TableDesc, merged, owner_of, types_in};
use crate::error::{At, Code, Result, SqlError, SqlState};
use crate::log::record::Change;
use crate::parser::Parser;
use crate::settings::{FUNCTION_CALLS, XQUERY_STATIC_TYPING};
use crate::txn::{LockMode, Txn};
use crate::value::datetime::Now;

/// What a schema statement did to the definitions.
#[derive(Default)]
pub(super) struct Defined {
    /// How it completed. It has a warning if it granted or revoked less
    /// than it named.
    pub(super) completion: Completion,
    /// The storage and indexes of a table it created.
    pub(super) made: Option<Made>,
    /// What it took away.
    pub(super) dropped: Dropped,
    /// Of a table it created, its engine and its storage's generation.
    pub(super) placed: Option<(String, u32)>,
    /// The locks it needs beside its object's, on the names it reads or
    /// changes the definitions of.
    pub(super) locks: Vec<(QualifiedName, LockMode)>,
    /// The tables whose rows must satisfy a constraint it added (`db/domains.rs`).
    pub(super) validate: Vec<QualifiedName>,
    /// The assertion it created, checked as it ends (`db/assertions.rs`).
    pub(super) asserted: Option<QualifiedName>,
}

impl Session {
    /// `statement`, written `text`, in transaction `tx`. Its change is
    /// staged with the transaction's.
    pub(super) fn schema_statement(&self, st: &Arc<State>, tx: &Txn, statement: &SchemaStatement, text: &str) -> Result<Completion> {
        // Its own texts read again as the session read it (RULES.md D74).
        let _calls = Parser::refusing_calls(text, st.settings.is_on(FUNCTION_CALLS));
        // [XQuery §5.2.3] Its definitions typed statically as the session
        // asks, logged with it (RULES.md D106).
        let _typed = making_typed(st.settings.is_on(XQUERY_STATIC_TYPING));
        let schema = self.default_schema();
        let object = self.object_of(st, statement, &schema)?;
        // [EXTENSION] A model's text logged with the shape it is of.
        let shaped = Self::shaped_model(st, statement, &schema)?;
        let text = shaped.as_deref().unwrap_or(text);
        self.refuse_declared(st, statement, (&object, &schema))?;
        if let SchemaStatement::Grant(_) = statement {
            self.grant_allowed(st, statement, &schema)?;
        }
        st.acquire_name(tx, &object, LockMode::Exclusive)?;
        // The generated columns a REVOKE with CASCADE loses are dropped
        // first (`db/generated/named.rs`).
        let mut lost = Vec::new();
        if let SchemaStatement::Revoke(r) = statement
            && r.behavior == DropBehavior::Cascade
        {
            let fresh = self.definitions(self.db.snapshot()?)?;
            let a = self.grantor(&fresh, r.grantor)?;
            lost = fresh.generations_revoked((&a, &schema), r).or_at(r.table.at)?;
        }
        if let SchemaStatement::Role(r) = statement {
            lost = self.role_generations(r)?;
        }
        self.dropping_generations(tx, &lost, || {
            self.revert_impacted(tx, statement)?;
            self.revert_role_impacted(tx, statement)?;
            self.staged_statement(tx, statement, (text, object))
        })
    }

    /// [ISO/IEC 9075:1992 §11.36 AR1] That the GRANT `statement`, its
    /// names in schema `schema`, is one the session may make of the
    /// definitions `st`. It is checked before the grant locks what it names,
    /// so a grant refused holds no lock of it. Under the lock it is made
    /// again on the definitions then.
    ///
    /// # Errors
    ///
    /// As the grant's own on `st`.
    fn grant_allowed(&self, st: &State, statement: &SchemaStatement, schema: &str) -> Result<()> {
        let (auth, role) = (self.auth(), self.role.borrow().clone());
        let mut probe = State::clone(st);
        let defined = probe.define(((&auth, role.as_deref()), schema, self.now.get()), statement, (None, None, &mut Epochs::fresh()))?;
        defined.made.iter().for_each(Made::discard);
        Ok(())
    }

    /// `statement`, written `text`, staged with transaction `tx`'s changes
    /// once the locks of all it defines or changes are held. The lock of
    /// `object` is held already. Each time it needs one more lock, it is
    /// made again on the definitions then.
    fn staged_statement(&self, tx: &Txn, statement: &SchemaStatement, (text, object): (&str, QualifiedName)) -> Result<Completion> {
        let schema = self.default_schema();
        // [ISO/IEC 9075:1992 §5.3 SR18; ISO/IEC 9075-2:2023 §11.60 GR5] The
        // displacement of a datetime it writes without one, and the
        // timestamps of what it makes, are logged with it.
        let now = self.now.get();
        let mut held = vec![(object, LockMode::Exclusive)];
        let mut epochs = Epochs::fresh();
        loop {
            let fresh = self.definitions(self.db.snapshot()?)?;
            let mut next = State::clone(&fresh);
            // Made again, it takes the epochs it took before (RULES.md D3411).
            epochs = epochs.again();
            let (auth, role) = (self.auth(), self.role.borrow().clone());
            let defined = next.define(((&auth, role.as_deref()), &schema, now), statement, (None, None, &mut epochs))?;
            let wanted: Vec<(QualifiedName, LockMode)> = defined.locks.iter().filter(|l| !held.contains(l)).cloned().collect();
            if wanted.is_empty() {
                let next = Arc::new(next);
                // What it made is never published if a check fails, so it
                // is discarded then.
                let filled = match self.filled_and_checked(&next, tx, statement, &defined) {
                    Ok(filled) => filled,
                    Err(e) => {
                        defined.made.iter().for_each(Made::discard);
                        return Err(e);
                    }
                };
                let (sql, placed, epochs) = (text.to_owned(), defined.placed, epochs.given());
                let typed = making_typed_now();
                let change =
                    Change::Defined { auth: auth.clone(), role: role.clone(), schema, now, sql, placed, epochs, typed, numbered: true };
                self.stage(&fresh, tx, Changed { next, change, made: defined.made })?;
                // [§14.11 GR3] No row inserted is no data.
                let completion = if filled == Some(0) { Completion::NoData } else { defined.completion };
                return Ok(long_texts::warned(completion, text, || long_texts::of_statement(statement)));
            }
            // Made again once the locks are held, on the definitions then.
            defined.made.iter().for_each(Made::discard);
            for (name, mode) in wanted {
                fresh.acquire_name(tx, &name, mode)?;
                held.push((name, mode));
            }
        }
    }

    /// The rows `statement` puts in what it made, then the checks
    /// `defined` asks for. Returns how many rows a table created WITH DATA
    /// was given, if it was.
    ///
    /// # Errors
    ///
    /// The error of filling, of a row that breaks a constraint added, or of
    /// an assertion created that does not hold.
    fn filled_and_checked(&self, next: &Arc<State>, tx: &Txn, statement: &SchemaStatement, defined: &Defined) -> Result<Option<usize>> {
        // [ISO/IEC 9075-2:2023 §11.3 GR10] The rows of the query of a table
        // created WITH DATA are inserted before it is staged.
        let mut filled = None;
        if let SchemaStatement::Table(t) = statement {
            filled = self.inserted_data(next, tx, t)?;
        }
        if let SchemaStatement::Vector(v) = statement {
            self.pipeline_filled(next, tx, v)?;
        }
        for table in &defined.validate {
            validate_rows(next, tx, table, self.effects(next))?;
        }
        if let Some(a) = &defined.asserted {
            next.check_assertion(tx, a)?;
            next.start_totals(tx, a)?;
            // Checked whole, so not again of rows written before.
            self.deferral.borrow_mut().forget(a, next.list_space())?;
        }
        Ok(filled)
    }

    /// The object `statement` defines or alters, or grants or revokes
    /// privileges on, its name qualified by `schema`.
    ///
    /// # Errors
    ///
    /// For an object defined or altered, SQLCODE -104 if its schema is not
    /// the session's own.
    fn object_of(&self, st: &State, statement: &SchemaStatement, schema: &str) -> Result<QualifiedName> {
        match statement {
            SchemaStatement::Table(t) => self.own_object(st, &t.name, (schema, "ISO/IEC 9075:1992 §11.3 AR1")),
            SchemaStatement::View(v) => self.own_object(st, &v.name, (schema, "ISO/IEC 9075:1992 §11.19 AR1")),
            SchemaStatement::Grant(p) => Ok(qualify(&p.table, schema)),
            SchemaStatement::Revoke(r) => Ok(qualify(&r.table, schema)),
            SchemaStatement::SchemaPrivileges(s) => super::future::set_lock(st, s.set()),
            SchemaStatement::Role(r) => self.role_access(st, r),
            SchemaStatement::Domain(d) => self.own_object(st, &d.name, (schema, "ISO/IEC 9075:1992 §11.21 AR1")),
            SchemaStatement::Assertion(a) => self.own_object(st, &a.name, (schema, "ISO/IEC 9075:1992 §11.34 AR1")),
            SchemaStatement::Collation(c) => self.own_object(st, &c.name, (schema, "ISO/IEC 9075-2:2023 §11.43 SR1")),
            SchemaStatement::Sequence(d) => self.own_object(st, &d.name, (schema, "ISO/IEC 9075-2:2023 §11.72 SR4")),
            SchemaStatement::Type(d) => self.own_object(st, &d.name, (schema, "ISO/IEC 9075-2:2023 §11.51 AR1")),
            SchemaStatement::Trigger(t) => self.own_object(st, &t.name, (schema, "ISO/IEC 9075-2:2023 §11.49 AR1")),
            SchemaStatement::Routine(r) => self.own_object(st, &r.name, (schema, "ISO/IEC 9075-2:2023 §11.60 AR1")),
            SchemaStatement::Module(m) => self.own_object(st, &m.name, (schema, "ISO/IEC 9075-4:2006 draft §9.21 AR1")),
            SchemaStatement::Graph(g) => self.own_object(st, &g.name, (schema, "EXTENSION")),
            SchemaStatement::AlterGraph(a) => self.own_object(st, &a.name, (schema, "EXTENSION")),
            SchemaStatement::Vector(v) => {
                Session::plugin_registered(st, statement, schema)?;
                self.own_object(st, v.name(), (schema, "EXTENSION"))
            }
            SchemaStatement::Extension(e) => Ok(super::extensions::extension_lock(&e.definition().name)),
            SchemaStatement::Comment(c) => self.comment_access(st, c, schema),
            SchemaStatement::GraphType(t) => self.own_object(st, &t.name, (schema, "EXTENSION")),
            SchemaStatement::GqlGraph(g) => self.own_object(st, &g.name, (schema, "EXTENSION")),
            // [EXTENSION] Owned as CREATE COLLATION's is [ISO/IEC 9075-2:2023 §11.43 SR1].
            SchemaStatement::XmlSchema(x) => self.own_object(st, &x.name, (schema, "EXTENSION")),
            SchemaStatement::XQueryModule(m) | SchemaStatement::AlterXQueryModule(m) => self.own_object(st, &m.name, (schema, "EXTENSION")),
            SchemaStatement::AlterType(_)
            | SchemaStatement::Method(_)
            | SchemaStatement::Cast(_)
            | SchemaStatement::Ordering(_)
            | SchemaStatement::Transform(_)
            | SchemaStatement::AlterTransform(_) => self.type_object(st, statement, schema),
            // Only the owner of its schema alters a sequence generator or a domain.
            SchemaStatement::AlterSequence(a) => {
                self.altered(st, (&a.name, schema), ("ISO/IEC 9075-2:2023 §11.73 AR1", "sequence generator"))
            }
            SchemaStatement::AlterDomain(a) => self.altered(st, (&a.name, schema), ("ISO/IEC 9075:1992 §11.22 AR1", "domain")),
        }
    }

    /// The `kind` named `name`, qualified by `schema` if written without
    /// one, in a schema the session owns, as the rule `cited` says.
    fn altered(&self, st: &State, (name, schema): (&TableName, &str), (cited, kind): (&str, &str)) -> Result<QualifiedName> {
        let qn = qualify(name, schema);
        if !self.owns_schema(st, &qn.auth) {
            let msg = format!("[{cited}] {kind} {qn} is in a schema {} does not own", self.auth());
            return Err(SqlError::new(Code::Privilege, msg).or_at(name.at));
        }
        Ok(qn)
    }

    /// The name `name` of an object to define, qualified by the session's
    /// default schema `schema` if written without one [ISO/IEC 9075:1992
    /// §5.4 SR8b], in a schema the session owns, as the rule `cited`, its
    /// standard named, says. A schema not there is refused as the object
    /// is defined.
    fn own_object(&self, st: &State, name: &TableName, (schema, cited): (&str, &str)) -> Result<QualifiedName> {
        let qn = qualify(name, schema);
        if st.catalog.schema_exists(&qn.auth) && !self.owns_schema(st, &qn.auth) {
            let msg = format!("[{cited}] {} is in schema {}, which {} does not own", qn.ident, qn.auth, self.auth());
            return Err(SqlError::new(Code::Privilege, msg).or_at(name.at));
        }
        Ok(qn)
    }
}

impl Session {
    /// Whether an enabled authorization identifier of the session owns the
    /// schema `schema` [ISO/IEC 9075:1992 §11.1 GR2; ISO/IEC 9075-2:2023
    /// §4.42.4] (`owner_of`). That is its user, its role, or a role
    /// applicable for that role. It is the Access Rule of every statement
    /// that defines or changes what is in the schema. None owns
    /// DEFINITION_SCHEMA, the database's own, whose tables of kept totals
    /// (`db/assertions/kept.rs`) no statement names \[§21.1\].
    pub(super) fn owns_schema(&self, st: &State, schema: &str) -> bool {
        let authorization = self.authorization();
        schema != crate::system::DEFINITION_SCHEMA && authorization.of(st.catalog.roles()).cell.includes(owner_of(&*st.catalog, schema))
    }
}

impl State {
    /// Makes `statement` of the cell `auth` and `role` [ISO/IEC 9075-2:2023
    /// §4.42.1.2], its names in schema `schema`, run as CURRENT_TIMESTAMP
    /// was `now`. Its datetimes are of `now`'s displacement, and what it
    /// makes is stamped with `now` \[§11.60 GR5\]. A table it creates is
    /// given `placed`'s engine and generation and `made`'s storage, if
    /// given. A sequence generator it defines or restarts takes its epoch
    /// from `epochs`, and a routine or method specification it makes its
    /// order of creation (RULES.md D3410).
    pub(super) fn define(
        &mut self,
        ((auth, role), schema, now): ((&str, Option<&str>), &str, Now),
        statement: &SchemaStatement,
        (placed, made, epochs): (Option<&(String, u32)>, Option<&Made>, &mut Epochs),
    ) -> Result<Defined> {
        self.stamp = now;
        let zone = now.zone;
        let defined = match statement {
            SchemaStatement::Table(t) => self.table_statement((schema, zone), t, (placed, made, epochs)),
            SchemaStatement::View(v) => {
                let defined = self.create_view(schema, v)?;
                self.with_future(SchemaObjects::Views, &qualify(&v.name, schema), defined)
            }
            SchemaStatement::Grant(p) => self.grant_statement((auth, role), schema, p),
            SchemaStatement::Revoke(r) => {
                let a = self.cell_grantor((auth, role), r.grantor).or_at(r.table.at)?;
                self.revoke((&a, schema), r)
            }
            SchemaStatement::Role(r) => self.role_statement((auth, role), r),
            SchemaStatement::Domain(d) => self.create_domain((schema, zone), d),
            SchemaStatement::Assertion(a) => self.create_assertion(schema, a, made),
            SchemaStatement::Collation(c) => self.create_collation((auth, schema), c),
            SchemaStatement::AlterDomain(a) => self.alter_domain((schema, zone), a),
            SchemaStatement::Sequence(d) => {
                let defined = self.create_sequence(schema, d, epochs)?;
                self.with_future(SchemaObjects::Sequences, &qualify(&d.name, schema), defined)
            }
            SchemaStatement::AlterSequence(a) => self.alter_sequence(schema, a, epochs),
            SchemaStatement::Type(d) => self.create_user_type(schema, d, epochs),
            SchemaStatement::Trigger(t) => self.create_trigger(schema, t),
            SchemaStatement::Routine(r) => self.create_routine(schema, r, epochs),
            SchemaStatement::Module(m) => self.create_module((schema, zone), m, (made, epochs)),
            SchemaStatement::AlterType(a) => self.alter_user_type(schema, a, epochs),
            SchemaStatement::Method(m) => self.create_method(schema, m, epochs),
            SchemaStatement::Cast(c) => self.create_cast(schema, c),
            SchemaStatement::Ordering(o) => self.create_ordering(schema, o),
            SchemaStatement::Transform(t) => self.create_transform(schema, t),
            SchemaStatement::AlterTransform(t) => self.alter_transform(schema, t),
            SchemaStatement::Graph(g) => self.create_graph(schema, g),
            SchemaStatement::AlterGraph(a) => self.alter_graph(schema, a),
            SchemaStatement::Vector(v) => self.vector_statement(schema, v),
            SchemaStatement::Extension(e) => self.extension_statement(e),
            SchemaStatement::GraphType(t) => self.create_graph_type(schema, t),
            SchemaStatement::GqlGraph(g) => self.record_gql_graph(schema, g),
            SchemaStatement::XmlSchema(x) => self.create_xml_schema(schema, x),
            SchemaStatement::XQueryModule(m) => self.create_xquery_module(schema, m),
            SchemaStatement::AlterXQueryModule(m) => self.alter_xquery_module(schema, m),
            SchemaStatement::SchemaPrivileges(s) => self.schema_privileges((auth, role), s),
            SchemaStatement::Comment(c) => self.comment((auth, schema), c),
        }?;
        self.prune_comments();
        Ok(defined)
    }

    /// GRANT `p` of the cell `auth` and `role`, its names in schema `schema`.
    fn grant_statement(&mut self, (auth, role): (&str, Option<&str>), schema: &str, p: &PrivilegeDefinition) -> Result<Defined> {
        let a = self.cell_grantor((auth, role), p.grantor).or_at(p.table.at)?;
        let mut defined = self.grant(&a, schema, p)?;
        self.module_grants_upgraded();
        // So no role is created of a grantee's name meanwhile.
        defined.locks.push((super::roles::roles_lock(), LockMode::Shared));
        Ok(defined)
    }

    /// [ISO/IEC 9075:1992 §11.3] CREATE TABLE `t`, its names in schema
    /// `schema`, as `create_table` makes it. \[EXTENSION\] (RULES.md D143)
    /// A node or edge table joins SYS_GRAPH. \[EXTENSION\] (RULES.md D3033)
    /// The table takes the privileges on its schema's future tables; what
    /// it made is discarded if it cannot.
    fn table_statement(
        &mut self,
        (schema, zone): (&str, i16),
        t: &TableDefinition,
        (placed, made, epochs): (Option<&(String, u32)>, Option<&Made>, &mut Epochs),
    ) -> Result<Defined> {
        let mut defined = self.create_table((schema, zone), t, (placed, made, epochs))?;
        let granted = self.refresh_sys_graphs().and_then(|()| self.grant_future_on(SchemaObjects::Tables, &qualify(&t.name, schema)));
        if let Err(e) = granted {
            defined.made.iter().for_each(Made::discard);
            return Err(e);
        }
        // [EXTENSION] RULES.md D3256 So no privilege of many schemas is
        // granted or revoked before it commits.
        defined.locks.push((super::future::future_lock(), LockMode::Shared));
        Ok(defined)
    }

    /// Makes the definition `sql`, a schema statement logged
    /// (`Change::Defined`), again, with the epochs it logged. Returns what
    /// it took away.
    ///
    /// # Errors
    ///
    /// The statement's own. SQLCODE -910 if it is not a schema statement.
    pub(super) fn redefine(
        &mut self,
        (cell, schema, now): ((&str, Option<&str>), &str, Now),
        sql: &str,
        (placed, made, epochs): (Option<&(String, u32)>, Option<&Made>, &mut Epochs),
    ) -> Result<Dropped> {
        let SqlStatement::Schema { statement, .. } = Parser::for_stored(sql)?.sql_statement()? else {
            return Err(api(format!("[DESIGN] {sql} is not a schema statement")));
        };
        Ok(self.define((cell, schema, now), &statement, (placed, made, epochs))?.dropped)
    }

    /// [ISO/IEC 9075:1992 §11.3] Creates base table `t` in schema `schema`,
    /// the generator of its identity column given its epoch from `epochs`.
    fn create_table(
        &mut self,
        (schema, zone): (&str, i16),
        t: &TableDefinition,
        (placed, made, epochs): (Option<&(String, u32)>, Option<&Made>, &mut Epochs),
    ) -> Result<Defined> {
        let qn = qualify(&t.name, schema);
        if let Some((engine, _)) = placed {
            self.placement.insert(qn.clone(), engine.clone());
        }
        // [EXTENSION] A partition's columns are its parent's (RULES.md D153).
        let mut desc = match t.partitioning.as_deref().and_then(|p| p.of.as_ref()) {
            Some(of) => self.partition_described(schema, (t, of), placed)?,
            None => self.table_described((schema, zone), t, placed)?,
        };
        self.give_epochs(&mut desc, epochs)?;
        let mut catalog = self.catalog.duplicate();
        catalog.add_table(desc.clone());
        let partition_locks = self.define_partitioning(&mut *catalog, (schema, zone), t, &desc)?;
        let mut built = self.place_table(&mut *catalog, &desc, made)?;
        self.derive_indexes(&mut *catalog, &desc.name, (&mut built, made))?;
        // [EXTENSION] The global indexes its keys need (RULES.md D157).
        self.sync_globals(&mut *catalog, &desc.name, (&mut built, made, None))?;
        // [ISO/IEC 9075-2:2023 §11.3 GR1c] A system-versioned table has its
        // history table made (RULES.md D82). [EXTENSION] So does a
        // partition of a system-versioned table (RULES.md D159).
        let of_versioned = catalog
            .partitioning()
            .of(&desc.name)
            .is_some_and(|o| catalog.table(&super::write::system_time::history_name(&o.parent)).is_some());
        if t.versioning.is_some() || of_versioned {
            built.tables.push(self.versioned_table(&mut *catalog, &desc, made).or_at(t.name.at)?);
        }
        self.catalog = Arc::from(catalog);
        let mut reads = read_by(&desc);
        // [ISO/IEC 9075-2:2023 §11.3] What its columns were found from is
        // locked, so they are found alike at commit (`db/contents.rs`).
        for name in contents_read(t, schema) {
            if name != qn && !reads.contains(&name) {
                reads.push(name);
            }
        }
        let mut locks = in_schema(&qn, reads);
        locks.extend(partition_locks);
        Ok(Defined { made: Some(built), placed: Some((desc.engine, desc.generation)), locks, ..Defined::default() })
    }

    /// [ISO/IEC 9075:1992 §11.3] The descriptor of base table `t` in schema
    /// `schema`, its constraints bound, with `placed`'s generation or one
    /// after the last of its name. Its rules are checked, and nothing is
    /// made.
    pub(super) fn table_described(
        &mut self,
        (schema, zone): (&str, i16),
        t: &TableDefinition,
        placed: Option<&(String, u32)>,
    ) -> Result<TableDesc> {
        let qn = qualify(&t.name, schema);
        self.new_object(&qn, "§11.3 SR2").or_at(t.name.at)?;
        let earlier: Vec<TableDesc> = self.catalog.tables().into_iter().filter(|d| d.name.auth == qn.auth).cloned().collect();
        let keys: Vec<Vec<_>> = earlier.iter().map(|_| Vec::new()).collect();
        let owner = owner_of(&*self.catalog, &qn.auth).to_owned();
        let (mut desc, pending) =
            self.describe_table((&qn.auth, &owner, schema, zone, Within::Session), t, &earlier, &keys).or_at(t.name.at)?;
        self.constraint_schemas(&qn, (&desc.constraints, &pending)).or_at(t.name.at)?;
        // Another table of the name, dropped, had a generation of its own.
        desc.generation = placed.map_or_else(|| self.retired.get(&qn).map_or(0, |g| g.saturating_add(1)), |(_, g)| *g);
        // Its foreign keys and CHECKs, it among the tables they may name.
        let mut staged = self.catalog.duplicate();
        staged.add_table(desc.clone());
        let saved = mem::replace(&mut self.catalog, Arc::from(staged));
        let completed = self.complete_tables(schema, std::slice::from_mut(&mut desc), std::slice::from_ref(&pending));
        self.catalog = saved;
        // An error of a CHECK, bound from its own text, is placed at the table.
        completed.or_at(t.name.at)?;
        self.check_new_objects(std::slice::from_ref(&desc))?;
        Ok(desc)
    }

    /// [ISO/IEC 9075:1992 §11.19] Creates view `v` in schema `schema`.
    fn create_view(&mut self, schema: &str, v: &ViewDefinition) -> Result<Defined> {
        let qn = qualify(&v.name, schema);
        self.new_object(&qn, "§11.19 SR3").or_at(v.name.at)?;
        self.define_views((&qn.auth, schema), std::slice::from_ref(v))?;
        let reads = self.catalog.view(&qn).map(|view| view.reads.clone()).unwrap_or_default();
        Ok(Defined { locks: in_schema(&qn, reads), ..Defined::default() })
    }

    /// Checks that `qn` may name a table or view defined now. Its schema
    /// must exist and hold no table, view or property graph of the name, as
    /// the Syntax Rule `rule_cited` says.
    pub(super) fn new_object(&self, qn: &QualifiedName, rule_cited: &str) -> Result<()> {
        if !self.catalog.schema_exists(&qn.auth) {
            let msg = format!("[ISO/IEC 9075:1992 {rule_cited}] there is no schema {0}: CREATE SCHEMA AUTHORIZATION {0} first", qn.auth);
            return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME));
        }
        if self.catalog.table(qn).is_some() || self.catalog.view(qn).is_some() {
            return Err(rule(format!("[ISO/IEC 9075:1992 {rule_cited}] schema {} has a table or view {} already", qn.auth, qn.ident)));
        }
        if self.catalog.graph(qn).is_some() {
            let msg = format!(
                "[EXTENSION] schema {} has a property graph {} already, whose names are those of its tables and views",
                qn.auth, qn.ident
            );
            return Err(rule(msg));
        }
        Ok(())
    }

    /// [ISO/IEC 9075:1992 §11.36] GRANT `p` by `auth`, its names in schema
    /// `schema`. What `auth` holds with grant option of what it names is
    /// granted, with a warning for the rest \[GR14, GR15\].
    pub(super) fn grant(&mut self, auth: &str, schema: &str, p: &PrivilegeDefinition) -> Result<Defined> {
        let on_object = match p.object {
            PrivilegeObject::Collation => Some(self.grant_collation_usage(auth, p)),
            PrivilegeObject::CharacterSet => Some(Self::grant_character_set_usage(p)),
            PrivilegeObject::Domain => Some(self.grant_usage(auth, schema, p)),
            PrivilegeObject::Sequence => Some(self.grant_sequence_usage(auth, schema, p)),
            PrivilegeObject::Module => Some(self.grant_on_module(auth, schema, p)),
            PrivilegeObject::Graph => Some(self.grant_on_graph(auth, schema, p)),
            PrivilegeObject::Model => Some(self.grant_model_execute(auth, schema, p)),
            PrivilegeObject::XmlSchema => Some(self.grant_xml_schema_usage(auth, schema, p)),
            PrivilegeObject::XQueryModule => Some(self.grant_xquery_module_usage(auth, schema, p)),
            PrivilegeObject::Type | PrivilegeObject::SpecificRoutine(_) | PrivilegeObject::Routine(_) => {
                Some(self.grant_on_type(auth, schema, p))
            }
            PrivilegeObject::Table => None,
        };
        if let Some(granted) = on_object {
            return granted.or_at(p.table.at);
        }
        let (granted, warned) = self.describe_grant((auth, schema), p).or_at(p.table.at)?;
        let name = qualify(&p.table, schema);
        let mut catalog = self.catalog.duplicate();
        let mut all: Vec<_> = catalog.privileges(&name).into_iter().cloned().collect();
        all.extend(granted);
        catalog.set_privileges(&name, merged(all));
        self.catalog = Arc::from(catalog);
        let completion = if warned { Completion::Warning(SqlState::PRIVILEGE_NOT_GRANTED) } else { Completion::Success };
        Ok(Defined { completion, ..Defined::default() })
    }
}

/// The table the logged statement `sql` created, its names in schema
/// `schema`, if it created one.
pub(super) fn created(schema: &str, sql: &str) -> Option<QualifiedName> {
    let Ok(SqlStatement::Schema { statement: SchemaStatement::Table(t), .. }) = Parser::for_stored(sql).and_then(|mut p| p.sql_statement())
    else {
        return None;
    };
    Some(qualify(&t.name, schema))
}

/// The shared locks a table or view `qn` defined takes beside its own.
/// They are those of what it reads, `reads`, and of its schema, which is
/// then not dropped meanwhile (`db/drop.rs`).
pub(super) fn in_schema(qn: &QualifiedName, reads: Vec<QualifiedName>) -> Vec<(QualifiedName, LockMode)> {
    reads.into_iter().chain([QualifiedName::of_schema(&qn.auth)]).map(|name| (name, LockMode::Shared)).collect()
}

/// The tables other than `desc` its foreign keys reference and its CHECKs
/// read, the collations made its columns are of, which are not reverted
/// meanwhile (`db/collations/revert.rs`), and the user-defined types they
/// are based on, which are not dropped meanwhile (`db/user_types.rs`).
fn read_by(desc: &TableDesc) -> Vec<QualifiedName> {
    let mut read: Vec<QualifiedName> = Vec::new();
    desc.columns.iter().for_each(|c| types_in(&c.data_type, &mut read));
    for name in desc.columns.iter().filter_map(|c| c.collation.clone()).filter(is_made) {
        if !read.contains(&name) {
            read.push(name);
        }
    }
    for c in &desc.constraints {
        let names = match &c.kind {
            ConstraintKind::ForeignKey(fk) => vec![fk.table.clone()],
            ConstraintKind::Check { reads, .. } => reads.clone(),
            ConstraintKind::Connection(k) => k.clauses.iter().flat_map(|(f, t)| [f.clone(), t.clone()]).collect(),
            ConstraintKind::NotNull(_) | ConstraintKind::Unique { .. } => Vec::new(),
        };
        for name in names {
            if name != desc.name && !read.contains(&name) {
                read.push(name);
            }
        }
    }
    read
}
