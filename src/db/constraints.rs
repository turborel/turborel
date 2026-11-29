//! \[EXTENSION\] Table constraints defined [ISO/IEC 9075:1992 §11.4, §11.6
//! to §11.9]. A table's NOT NULL, UNIQUE, PRIMARY KEY, FOREIGN KEY and
//! CHECK constraints are described for the catalog, each named [§10.6].
//! Its foreign keys are resolved once every table of the schema is known,
//! so a table may reference one defined after it, or itself. What they
//! require of the rows is checked at the end of each statement, or at
//! commit if deferred (`db/integrity.rs`). `constraints/names.rs` lists
//! their names and checks the schemas they are named in.

use super::State;
use crate::ast::{
    Check, ColumnConstraintKind, ColumnDefinition, ColumnGeneration, IMPLICIT_NULLS_DISTINCT, Literal, NamedTable, QuerySpecification,
    References, SelectItem, SelectList, SelectSublist, TableConstraint, TableConstraintKind, TableElement, TableExpression, TableName,
    TableReference, ValueExpression, ValueSpecification,
};
use crate::binder::{self, Context, Invoked, Purpose, Referencing, Uses, bind_select, qualify};
use crate::catalog::{
    Connection, ConstraintAttributes, ConstraintDesc, ConstraintKind, ForeignKey, Horizon, QualifiedName, TableDesc, applicable, owner_of,
    sole,
};
use crate::error::{At, Code, Result, SqlError, Subject};
use crate::lexer::kw;
use crate::logical::{Cond, LogicalPlan};
use crate::params::Params;
use crate::parser::Parser;
use crate::value::Decimal;

mod names;
mod not_null;
pub(in crate::db) mod periods;
mod referenced;

/// A FOREIGN KEY of a table, described but not yet resolved. It holds its
/// name, the positions of its referencing columns, what it references, and
/// where it is written.
pub(in crate::db) struct Pending {
    pub(super) name: QualifiedName,
    columns: Vec<usize>,
    /// Its `<referencing period specification>`'s period, if written.
    period: Option<String>,
    references: References,
    at: usize,
    attributes: ConstraintAttributes,
}

/// A Syntax Rule violation.
fn rule(message: String) -> SqlError {
    SqlError::new(Code::SyntaxRule, message)
}

/// Where a table's constraints are defined, which decides the schema of a
/// constraint's name written without one, and the schemas one may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::db) enum Within {
    /// A `<schema definition>`. Names are in its schema \[§5.4 SR8a\], and
    /// in no other \[§10.6 SR1\].
    SchemaDefinition,
    /// A statement of a session, outside a `<schema definition>`. Names are
    /// in the session's default schema \[§5.4 SR8b\], or in any schema
    /// written. That may be another than its table's, as no Syntax Rule
    /// makes them one.
    Session,
    /// \[DESIGN\] A declared local temporary table \[§13.11\]. Names are in
    /// MODULE, its table's schema, and in no other, so a session's table
    /// puts no name in a schema other sessions share.
    Declared,
}

/// The constraints of a table being described. It holds the table's name
/// and columns, the constraint names taken, and what has been described so
/// far.
pub(in crate::db) struct Described<'a> {
    pub(super) table: &'a QualifiedName,
    pub(super) columns: &'a [crate::catalog::ColumnDesc],
    /// The names of constraints there are, of any schema.
    pub(super) taken: Vec<QualifiedName>,
    /// The schema of the names its CHECKs write without one \[§5.4 SR8\].
    names: String,
    /// Where it is defined.
    within: Within,
    pub(in crate::db) constraints: Vec<ConstraintDesc>,
    pub(in crate::db) pending: Vec<Pending>,
    /// The names written for constraints still to describe, which a name
    /// the implementation gives may not take \[§11.6 SR2\].
    reserved: Vec<QualifiedName>,
    /// The `<constraint attributes>` of the constraint being described.
    attributes: ConstraintAttributes,
}

impl<'a> Described<'a> {
    /// Nothing described yet, of table `table` with `columns`, its CHECKs'
    /// names of schema `names`, defined `within`, where `taken` are the
    /// names of the constraints there are.
    pub(in crate::db) fn new(
        (table, names, within): (&'a QualifiedName, &str, Within),
        columns: &'a [crate::catalog::ColumnDesc],
        taken: Vec<QualifiedName>,
    ) -> Described<'a> {
        Described {
            table,
            columns,
            taken,
            names: names.to_owned(),
            within,
            constraints: Vec::new(),
            pending: Vec::new(),
            reserved: Vec::new(),
            attributes: ConstraintAttributes::default(),
        }
    }

    /// \[§5.4 SR8\] The schema of a constraint's name written without one.
    /// It is that of the names the definition writes, or a declared
    /// table's own.
    fn home(&self) -> &str {
        match self.within {
            Within::SchemaDefinition | Within::Session => &self.names,
            Within::Declared => &self.table.auth,
        }
    }

    /// The constraint name `written`, its schema the one written or else
    /// the implicit one \[§5.4 SR8\].
    fn placed(&self, written: &TableName) -> QualifiedName {
        QualifiedName { auth: written.auth.clone().unwrap_or_else(|| self.home().to_owned()), ident: written.ident.clone() }
    }

    /// Why the constraint name `name` may not be written where it is, if it
    /// may not. It may not be of a schema other than the `<schema
    /// definition>`'s \[§10.6 SR1\] or a declared table's, nor MODULE for a
    /// table of a schema.
    fn misplaced(&self, name: &QualifiedName) -> Option<SqlError> {
        let home = self.home();
        let why = match self.within {
            Within::SchemaDefinition => format!("[ISO/IEC 9075:1992 §10.6 SR1] constraint {name} is not in schema {home}"),
            Within::Declared => format!("[DESIGN] constraint {name} of a declared local temporary table is in MODULE, its table's schema"),
            Within::Session => format!(
                "[DESIGN] constraint {name}: MODULE names a session's declared local temporary tables, not a schema [ISO/IEC 9075:1992 §5.4]"
            ),
        };
        let misplaced = match self.within {
            Within::SchemaDefinition | Within::Declared => name.auth != home,
            Within::Session => name.auth == kw::MODULE,
        };
        misplaced.then(|| rule(why))
    }

    /// \[§10.6 SR1, SR2; §11.6 SR2\] The name of a constraint. It is
    /// `written`, in the schema it is placed in, if no other constraint
    /// there has it. Otherwise it is the first free one of the
    /// implementation's, `TABLE_KIND1` and on, in the table's schema.
    fn name(&mut self, written: Option<&TableName>, kind: &str) -> Result<QualifiedName> {
        let auth = &self.table.auth;
        let name = match written {
            Some(n) => {
                let name = self.placed(n);
                if let Some(e) = self.misplaced(&name) {
                    return Err(e);
                }
                if self.taken.contains(&name) {
                    return Err(rule(format!("[ISO/IEC 9075:1992 §10.6 SR2] schema {} has a constraint {}", name.auth, name.ident)));
                }
                name
            }
            None => (1..=self.taken.len().saturating_add(self.reserved.len()).saturating_add(1))
                .map(|k| QualifiedName { auth: auth.clone(), ident: format!("{}_{kind}{k}", self.table.ident) })
                .find(|n| !self.taken.contains(n) && !self.reserved.contains(n))
                .unwrap_or_else(|| QualifiedName { auth: auth.clone(), ident: format!("{}_{kind}", self.table.ident) }),
        };
        self.taken.push(name.clone());
        Ok(name)
    }

    /// Reserves the names `written`, of constraints still to describe.
    pub(in crate::db) fn reserve<'n>(&mut self, written: impl Iterator<Item = &'n TableName>) {
        let placed: Vec<QualifiedName> = written.map(|n| self.placed(n)).collect();
        self.reserved.extend(placed);
    }

    /// The positions of the columns `names` \[§11.7 SR4, §11.8 SR6\]. Each
    /// is a column of the table, and none is named twice.
    fn positions(&self, names: &[String], rule_cited: &str) -> Result<Vec<usize>> {
        let mut positions = Vec::new();
        for n in names {
            let at = self.columns.iter().position(|c| c.name == *n).ok_or_else(|| {
                binder::no_column(self.table, format!("[ISO/IEC 9075:1992 {rule_cited}] {} has no column {n}", self.table), n)
            })?;
            if positions.contains(&at) {
                return Err(rule(format!("[ISO/IEC 9075:1992 {rule_cited}] column {n} is named twice")));
            }
            positions.push(at);
        }
        Ok(positions)
    }

    /// [ISO/IEC 9075-2:2023 §9.12 SR2j, SR2l] Checks the columns at
    /// `columns`, of a unique or referential constraint `what`, as operands
    /// of a grouping operation.
    ///
    /// A column of a type of a family built in whose ordering is EQUALS
    /// ONLY, as the geometry types' [ISO/IEC 13249-3:2016 (DIS, SC32
    /// N2593) §5.1.65], is ST-EC-ordered, so no such constraint is of it
    /// [ISO/IEC 9075-2:2023 §11.7 SR1, §11.8, §9.12 SR3] (RULES.md
    /// D120).
    fn grouped(&self, columns: &[usize], what: &str) -> Result<()> {
        let types = columns.iter().filter_map(|&i| self.columns.get(i)).map(|c| &c.data_type);
        types.into_iter().try_for_each(|t| {
            if let Some((family, kind)) = crate::value::types::family::family_of(t) {
                return Err(rule(format!(
                    "[ISO/IEC 9075-2:2023 §9.12 SR3] {what} groups values of {}, which has an ordering of EQUALS ONLY ({}), so it is ST-EC-ordered",
                    kind.name(),
                    family.relative_ordering()
                )));
            }
            binder::key_operand(t, what).and_then(|()| binder::orderless_operand(t, what))
        })
    }

    /// Adds the constraint `kind`, named `name` if written.
    fn add(&mut self, name: Option<&TableName>, word: &str, kind: ConstraintKind) -> Result<()> {
        if let ConstraintKind::Unique { columns, .. } = &kind {
            self.grouped(columns, word)?;
        }
        let name = self.name(name, word)?;
        self.constraints.push(ConstraintDesc { name, kind, attributes: self.attributes, domain: None });
        Ok(())
    }

    /// Adds the constraints of the column at `at`, `def` \[§11.4\].
    pub(in crate::db) fn column(&mut self, at: usize, def: &ColumnDefinition) -> Result<()> {
        for c in &def.constraints {
            self.attributes = c.attributes;
            let added = match &c.kind {
                ColumnConstraintKind::NotNull => self.add(c.name.as_ref(), "NOTNULL", ConstraintKind::NotNull(at)),
                ColumnConstraintKind::Unique { primary } => {
                    let kind = ConstraintKind::Unique {
                        columns: vec![at],
                        primary: *primary,
                        nulls_distinct: IMPLICIT_NULLS_DISTINCT,
                        period: None,
                    };
                    self.add(c.name.as_ref(), word(*primary), kind)
                }
                ColumnConstraintKind::References(r) => self.foreign_key(c.name.as_ref(), (vec![at], None), r, c.at),
                ColumnConstraintKind::Check(check) => self.check(c.name.as_ref(), check),
            };
            added.or_at(c.at)?;
        }
        // [ISO/IEC 9075-2:2023 §11.4 SR16b] An identity column is NOT NULL
        // NOT DEFERRABLE, and gets that constraint unless one is written.
        let written = self.constraints.iter().any(|c| c.kind == ConstraintKind::NotNull(at) && !c.attributes.deferrable);
        if matches!(def.generated.as_deref(), Some(ColumnGeneration::Identity { .. })) && !written {
            self.attributes = ConstraintAttributes::default();
            self.add(None, "NOTNULL", ConstraintKind::NotNull(at))?;
        }
        Ok(())
    }

    /// Adds the `<table constraint definition>` `c` \[§11.6\].
    pub(super) fn table_constraint(&mut self, c: &TableConstraint) -> Result<()> {
        self.attributes = c.attributes;
        let added = match &c.kind {
            TableConstraintKind::Unique { primary, columns, nulls_distinct, period } => {
                let columns = self.positions(columns, "§11.7 SR4")?;
                let (primary, nulls_distinct, period) = (*primary, *nulls_distinct, period.clone());
                let kind = ConstraintKind::Unique { columns, primary, nulls_distinct, period };
                self.add(c.name.as_ref(), word(primary), kind)
            }
            TableConstraintKind::ForeignKey { columns, period, references } => {
                let columns = self.positions(columns, "§11.8 SR6")?;
                self.foreign_key(c.name.as_ref(), (columns, period.clone()), references, c.at)
            }
            TableConstraintKind::Check(check) => self.check(c.name.as_ref(), check),
            // [EXTENSION] (§4.2) Its node tables are named in the schema of
            // the table's names.
            TableConstraintKind::Connection { clauses, cascade } => {
                let of = |n: &TableName| qualify(n, &self.names);
                let clauses = clauses.iter().map(|(from, to)| (of(from), of(to))).collect();
                self.add(c.name.as_ref(), "CONNECTION", ConstraintKind::Connection(Connection { clauses, cascade: *cascade }))
            }
        };
        added.or_at(c.at)
    }

    /// A FOREIGN KEY, resolved later (`State::resolve_foreign_key`).
    fn foreign_key(
        &mut self,
        name: Option<&TableName>,
        (columns, period): (Vec<usize>, Option<String>),
        references: &References,
        at: usize,
    ) -> Result<()> {
        self.grouped(&columns, "FOREIGN KEY")?;
        let name = self.name(name, "FOREIGN")?;
        self.pending.push(Pending { name, columns, period, references: references.clone(), at, attributes: self.attributes });
        Ok(())
    }

    /// A CHECK, its condition kept as written. It is bound once the table
    /// is known (`State::bind_checks`).
    fn check(&mut self, name: Option<&TableName>, check: &Check) -> Result<()> {
        let kind =
            ConstraintKind::Check { text: check.text.clone(), names: self.names.clone(), reads: Vec::new(), horizon: Horizon::default() };
        self.add(name, "CHECK", kind)
    }

    /// \[§11.7 SR5, SR6, SR7\] Checks that `table` has at most one PRIMARY
    /// KEY, and no two unique constraints on the same columns.
    pub(in crate::db) fn check_unique(table: &TableDesc) -> Result<()> {
        let unique: Vec<(&Vec<usize>, bool)> = table
            .constraints
            .iter()
            .filter_map(|c| if let ConstraintKind::Unique { columns, primary, .. } = &c.kind { Some((columns, *primary)) } else { None })
            .collect();
        if unique.iter().filter(|(_, primary)| *primary).count() > 1 {
            return Err(rule(format!("[ISO/IEC 9075:1992 §11.7 SR5, SR6] {} has more than one PRIMARY KEY", table.name)));
        }
        for (n, (a, _)) in unique.iter().enumerate() {
            let same = |b: &&Vec<usize>| a.len() == b.len() && a.iter().all(|c| b.contains(c));
            if unique.iter().skip(n.saturating_add(1)).any(|(b, _)| same(b)) {
                return Err(rule(format!("[ISO/IEC 9075:1992 §11.7 SR7] {} has two unique constraints on the same columns", table.name)));
            }
        }
        Ok(())
    }
}

/// The name a constraint's kind gives it, when none is written.
fn word(primary: bool) -> &'static str {
    if primary { "PRIMARY" } else { "UNIQUE" }
}

/// The constraints of `elements`, the definition of table `table` with
/// `columns`, its names of schema `names`, defined `within`. `taken` are
/// the constraint names there are. Returns their descriptors, and the
/// foreign keys still to resolve.
pub(super) fn describe(
    (table, names, within): (&QualifiedName, &str, Within),
    columns: &[crate::catalog::ColumnDesc],
    elements: &[&TableElement],
    taken: Vec<QualifiedName>,
) -> Result<(Vec<ConstraintDesc>, Vec<Pending>)> {
    let mut d = Described::new((table, names, within), columns, taken);
    d.reserve(elements.iter().flat_map(|el| match el {
        TableElement::Column(def) => def.constraints.iter().filter_map(|c| c.name.as_ref()).collect::<Vec<_>>(),
        TableElement::Constraint(c) => c.name.iter().collect(),
        TableElement::Options(o) => o.constraints.iter().filter_map(|c| c.name.as_ref()).collect(),
        // A LIKE is replaced by the columns it copies (`db/contents.rs`).
        // The self-referencing column's constraints have no written name.
        // A period's constraint is named apart (`db/constraints/periods.rs`).
        TableElement::Like(_) | TableElement::SelfReferencing(..) | TableElement::Period(_) => Vec::new(),
    }));
    let mut at = 0_usize;
    for el in elements {
        match el {
            TableElement::Column(def) => {
                d.column(at, def)?;
                at = at.saturating_add(1);
            }
            TableElement::Constraint(c) => d.table_constraint(c)?,
            // These were made columns first (`db/contents.rs`,
            // `db/typed.rs`). A period's constraint is described once its
            // columns are (`db/constraints/periods.rs`).
            TableElement::Like(_) | TableElement::SelfReferencing(..) | TableElement::Options(_) | TableElement::Period(_) => {}
        }
    }
    let probe = TableDesc {
        periods: Vec::new(),
        typed: None,
        name: table.clone(),
        columns: columns.to_vec(),
        constraints: d.constraints.clone(),
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
    };
    Described::check_unique(&probe)?;
    Ok((d.constraints, d.pending))
}

impl State {
    /// [ISO/IEC 9075:1992 §11.8 SR2, SR4] The base table `target`, which a
    /// foreign key references.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is a view, or not defined.
    fn referenced(&self, target: &QualifiedName) -> Result<&TableDesc> {
        self.catalog.table(target).ok_or_else(|| {
            if self.catalog.view(target).is_some() {
                return rule(format!("[ISO/IEC 9075:1992 §11.8 SR4] {target} is a view, not a base table"));
            }
            rule(format!("[ISO/IEC 9075:1992 §11.8 SR2] {target} is not defined"))
        })
    }

    /// [ISO/IEC 9075-2:2023 §9.15 SR4a] Each referencing column of the
    /// foreign key `p`, of `child`, of the collation of its column
    /// `referenced` of `parent`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if one is not. SQLCODE -900 for MATCH PARTIAL of a
    /// column of a collation.
    fn same_collations(&self, (child, parent): (&TableDesc, &TableDesc), p: &Pending, referenced: &[usize]) -> Result<()> {
        for (&c, &k) in p.columns.iter().zip(referenced) {
            let of = |t: &TableDesc, at: usize| t.columns.get(at).map_or(Ok(None), |column| self.column_collation(column));
            if of(child, c)? != of(parent, k)? {
                return Err(rule(format!(
                    "[ISO/IEC 9075-2:2023 §9.15 SR4a] the referencing columns of {} are not of the collations of those referenced",
                    p.name
                ))
                .or_at(p.at));
            }
            let collated = child.columns.get(c).is_some_and(|column| column.collation.is_some());
            if collated && p.references.match_type == crate::ast::MatchType::Partial {
                let msg = format!("[DESIGN] MATCH PARTIAL of {} is of a column of a collation, which is not implemented", p.name);
                return Err(SqlError::new(Code::Unsupported, msg).or_at(p.at));
            }
        }
        Ok(())
    }

    /// [ISO/IEC 9075:1992 §11.8] Resolves the FOREIGN KEY `p` of table
    /// `child`, its names of schema `names`, against the tables the
    /// catalog has.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 for a Syntax Rule it breaks. SQLCODE -104 if the owner
    /// of `child`'s schema lacks REFERENCES on a referenced column \[AR1\].
    pub(in crate::db) fn resolve_foreign_key(&self, names: &str, child: &TableDesc, p: &Pending) -> Result<ConstraintDesc> {
        let r = &p.references;
        let target = qualify(&r.table, names);
        let auth = owner_of(&*self.catalog, &child.name.auth);
        // [ISO/IEC 9075:1992 §18.1 GR3g] Its errors of what it references
        // are about the table referenced.
        let about = |e: SqlError| e.or_about_table(target.parts());
        let parent = self.referenced(&target).map_err(about).or_at(r.table.at)?;
        super::temporary::may_refer(child, parent, ("§11.8 SR4", "§11.8 SR5")).or_at(r.table.at)?;
        let period = periods::temporal_reference((child, parent), p, (&p.name, &target)).map_err(about).or_at(p.at)?;
        let keyed = period.as_ref().map(|(_, theirs)| theirs.as_str());
        let referenced = referenced::referenced_columns((&target, parent), (r.columns.as_deref(), keyed), p.at).map_err(about)?;
        // [SR7] As many referenced columns, each of the type of its
        // referencing column.
        let same = p.columns.len() == referenced.len() && child.types(&p.columns) == parent.types(&referenced);
        if !same {
            return Err(rule(format!(
                "[ISO/IEC 9075:1992 §11.8 SR7] the referencing columns of {} are not of the types of those referenced",
                p.name
            ))
            .or_at(p.at));
        }
        super::generated::generated_referencing(child, &p.columns, r, (&p.name, p.at))?;
        self.same_collations((child, parent), p, &referenced)?;
        // [AR1] The owner holds REFERENCES on each referenced column.
        let (held, _) = applicable(&*self.catalog, sole(&*self.catalog, auth), &target);
        if let Some(column) = referenced.iter().find(|c| !held.references.contains(c)) {
            let name = parent.columns.get(*column).map_or("?", |c| c.name.as_str());
            // [§18.1 GR3g] The error is about the column of the table
            // referenced.
            let subject = Subject { column: Some(name.to_owned()), ..Subject::table(target.parts()) };
            return Err(SqlError::new(Code::Privilege, format!("[ISO/IEC 9075:1992 §11.8 AR1] {auth} may not reference {target}.{name}"))
                .or_at(p.at)
                .about(subject));
        }
        let fk = ForeignKey {
            columns: p.columns.clone(),
            table: target,
            referenced,
            match_type: r.match_type,
            on_update: r.on_update,
            on_delete: r.on_delete,
            period,
        };
        Ok(ConstraintDesc { name: p.name.clone(), kind: ConstraintKind::ForeignKey(fk), attributes: p.attributes, domain: None })
    }

    /// [ISO/IEC 9075:1992 §11.9] Binds the CHECK conditions of `desc`, a
    /// table of the catalog now, recording the tables each one's
    /// subqueries read, and, the first time, the columns it sees of them
    /// and of `desc` \[§11.11 GR2, note\].
    ///
    /// # Errors
    ///
    /// As `check_condition`, if one does not bind.
    pub(in crate::db) fn bind_checks(&self, desc: &mut TableDesc) -> Result<()> {
        let (table, width) = (desc.name.clone(), desc.columns.len());
        let this = desc.clone();
        for c in &mut desc.constraints {
            let ConstraintKind::Check { text, names, reads, horizon } = &mut c.kind else { continue };
            let (invoked, uses, fresh) = (Invoked::default(), Uses::default(), horizon.widths.is_empty());
            let cond = self
                .bind_check(&table, (text, names, horizon), (fresh.then_some(&uses), &Referencing::default(), Some(&invoked)))
                .map_err(|e| SqlError { msg: format!("CHECK {}: {}", c.name, e.msg), pos: None, ..e })?;
            // [ISO/IEC 9075-2:2023 §11.9 SR1] A CHECK defined now reads no
            // system-time period.
            self.no_system_time(&binder::once_each(uses.into_inner()), (&format!("CHECK {}", c.name), "§11.9 SR1"), false)?;
            // [ISO/IEC 9075:1992 §11.6 GR3] One with a subquery that reads no table is checked over its table whole.
            *reads = Some(cond.tables()).filter(|t| !t.is_empty() || !cond.has_subquery()).unwrap_or_else(|| vec![table.clone()]);
            for other in reads.iter().filter(|t| **t != table).filter_map(|t| self.catalog.table(t)) {
                super::temporary::may_refer(&this, other, ("§11.9 SR3", "§11.9 SR4"))?;
            }
            if horizon.widths.is_empty() {
                let others: Vec<QualifiedName> = reads.iter().filter(|t| **t != table).cloned().collect();
                horizon.widths = std::iter::once((table.clone(), width)).chain(Horizon::of(&*self.catalog, &others).widths).collect();
            }
            // [ISO/IEC 9075-2:2023 §4.35.2] The routines it invokes are its
            // subject routines from now on.
            if horizon.routines.is_none() {
                *horizon =
                    std::mem::take(horizon).invoking(invoked.take()).indicating(invoked.take_indicated()).typing(invoked.take_typed());
            }
        }
        Ok(())
    }

    /// [ISO/IEC 9075:1992 §11.9] The condition `text` of a CHECK of table
    /// `table`, its names of schema `names`, bound over its columns, as its
    /// owner's, and as a constraint's (`Purpose::Constraint`), seeing the
    /// columns `horizon` says.
    ///
    /// # Errors
    ///
    /// If it does not parse or bind, as its rules say \[§11.9 SR1, SR2,
    /// SR5, SR6, AR1\].
    pub(in crate::db) fn check_condition(&self, table: &QualifiedName, check: (&str, &str, &Horizon)) -> Result<Cond> {
        self.bind_check(table, check, (None, &Referencing::default(), None))
    }

    /// The columns the condition of a domain constraint references, once
    /// each. It is bound over `probe`, a table of one column, VALUE's, as
    /// `check_condition` binds a CHECK's. VALUE names no column \[§11.21
    /// AR1\], so it is not among them.
    ///
    /// # Errors
    ///
    /// As `check_condition`'s.
    pub(in crate::db) fn value_uses(&self, probe: &QualifiedName, check: (&str, &str, &Horizon)) -> Result<Vec<(QualifiedName, String)>> {
        let uses = Uses::default();
        self.bind_check(probe, check, (Some(&uses), &Referencing::of_value(probe), None))?;
        Ok(binder::once_each(uses.into_inner()).into_iter().filter(|(table, _)| table != probe).collect())
    }

    /// [ISO/IEC 9075:1992 §21.3.18] The columns the CHECK `text` of table
    /// `table` references, once each. Its names are of schema `names`, and
    /// it sees the columns `horizon` says.
    ///
    /// # Errors
    ///
    /// As `check_condition`, if it does not bind.
    pub(crate) fn check_uses(&self, table: &QualifiedName, check: (&str, &str, &Horizon)) -> Result<Vec<(QualifiedName, String)>> {
        let uses = Uses::default();
        self.bind_check(table, check, (Some(&uses), &Referencing::default(), None))?;
        Ok(binder::once_each(uses.into_inner()))
    }

    /// The CHECK `text` of `table`, bound as `check_condition` says. Its
    /// column references are noted in `uses` and the routines it invokes in
    /// `invoked`, if given. What its REFERENCES depend on is noted in
    /// `referencing` \[§11.9 AR1\].
    pub(in crate::db) fn bind_check(
        &self,
        table: &QualifiedName,
        (text, names, horizon): (&str, &str, &Horizon),
        (uses, referencing, invoked): (Option<&Uses>, &Referencing, Option<&Invoked>),
    ) -> Result<Cond> {
        let (options, condition) = Parser::for_stored(text)?.check_condition()?;
        let from = TableReference::Table(NamedTable {
            table: TableName { auth: Some(table.auth.clone()), ident: table.ident.clone(), at: 0 },
            only: false,
            correlation: None,
            columns: None,
            system_time: None,
        });
        let table_expression =
            TableExpression { from: vec![from], where_clause: Some(condition), group_by: None, having: None, window: Vec::new() };
        // Its rows are selected as 1, so only the condition references a column.
        let one = ValueExpression::Value(ValueSpecification::Literal(Literal::Exact(Decimal::new(1_i128, 0_u32))));
        let select_list = SelectList::Values(vec![SelectSublist::Derived(SelectItem { value: one, alias: None, at: 0 })]);
        let spec = QuerySpecification { distinct: false, select_list, table_expression };
        // [ISO/IEC 9075-14:2006 draft §12.2 SR1, SR2] Its XML options are in scope.
        let params = Params::new().with_xml_options(options.as_ref());
        // As its schema's owner.
        let owner = owner_of(&*self.catalog, &table.auth);
        let cx = Context {
            purpose: Purpose::Constraint,
            horizon,
            uses,
            schema: names,
            referencing: Some(referencing),
            invoked,
            ..Context::new(self, owner, &params)
        };
        // A position in the condition's own text is none of a statement's.
        let bound = bind_select(cx, &spec).map_err(|e| SqlError { pos: None, ..e })?;
        referencing.check(owner)?;
        if let LogicalPlan::Project { input, .. } = bound.plan
            && let LogicalPlan::Filter { cond, .. } = *input
        {
            return Ok(cond);
        }
        Err(SqlError::new(Code::Api, format!("[DESIGN] a CHECK of {table} did not bind to a filter of its rows")))
    }
}
