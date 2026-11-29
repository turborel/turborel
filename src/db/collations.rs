//! \[EXTENSION\] [ISO/IEC 9075-2:2023 §4.3.6, §5.4 SR13a] Which collation a
//! name is, and what a table's columns and indexes are collated by (RULES.md
//! D60). The built-ins are of INFORMATION_SCHEMA; `<collation definition>`s
//! are in the catalog.

use std::collections::BTreeSet;

use std::sync::Arc;

mod revert;
mod usage;

pub(super) use revert::{added_collation, is_made};

use super::ddl::Dropped;
use super::definitions::Defined;
use super::generated::Named;
use super::revoke::Abandoned;
use super::{Session, State};
use crate::ast::{CollationDefinition, TableName, ValueSpecification};
use crate::binder::qualify;
use crate::catalog::{
    Catalog, CollationDesc, ColumnDesc, ColumnDomain, ConstraintDesc, ConstraintKind, DomainDesc, IndexDesc, QualifiedName, TableDesc,
    ViewDesc, Who, owner_of, sole,
};
use crate::error::{Code, Result, SqlError, SqlState, fail_with};
use crate::lexer::{Tok, delim, kw, lex};
use crate::params::{ParameterType, Params};
use crate::parser::Parser;
use crate::system::INFORMATION_SCHEMA;
use crate::value::collation::{CollationRef, default_pad};
use crate::value::{DataType, Value};

/// Which collation a statement of a session binds under.
#[derive(Debug, Clone)]
pub(super) enum Collating {
    /// The session's, as SET COLLATION last set it.
    AsSet,
    /// The one a prepared statement run now was prepared under.
    Fixed(Option<QualifiedName>),
}

impl Session {
    /// [ISO/IEC 9075-2:2023 §9.15 SR4c] The session's collation, as a
    /// statement bound now takes it.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2H000 if it was dropped since.
    pub(super) fn session_collation(&self, st: &State) -> Result<Option<CollationRef>> {
        let name = match &*self.prepared_collation.borrow() {
            Collating::AsSet => self.collation.borrow().clone(),
            Collating::Fixed(name) => name.clone(),
        };
        let Some(name) = name else { return Ok(None) };
        match st.collation_named(&name) {
            Some(found) => Ok(Some(found)),
            None => invalid_name(&name.to_string()),
        }
    }

    /// [ISO/IEC 9075-2:2023 §19.10] SET COLLATION `v`, or SET NO COLLATION
    /// for none. It begins no transaction.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `v` is no character string \[SR1\]; SQLSTATE 2H000
    /// if its value, trimmed, names no collation \[GR1a\].
    pub(super) fn set_collation(&self, st: &State, v: Option<&ValueSpecification>, params: &Params) -> Result<()> {
        let Some(v) = v else {
            self.collation.replace(None);
            return Ok(());
        };
        let (value, t) = self.value_in(st, v, params, Some(ParameterType::Varying))?;
        let Value::Char(text) = value.clone() else {
            return Err(SqlError::new(
                Code::SyntaxRule,
                format!("[ISO/IEC 9075-2:2023 §19.10 SR1] SET COLLATION takes a character string, not {t}"),
            ));
        };
        let trimmed = text.trim_matches(' ');
        let named = Parser::new(trimmed).and_then(|mut p| p.only_table_name()).ok().map(|name| collation_name(&name));
        match named.filter(|name| st.collation_named(name).is_some()) {
            Some(name) => {
                self.collation.replace(Some(name));
                Ok(())
            }
            None => invalid_name(trimmed),
        }
    }
}

/// [ISO/IEC 9075-2:2023 §19.10 GR1a] Invalid collation name.
fn invalid_name<T>(name: &str) -> Result<T> {
    fail_with(Code::Data, SqlState::INVALID_COLLATION_NAME, format!("[ISO/IEC 9075-2:2023 §19.10 GR1a] no collation {name}"))
}

impl State {
    /// The collation of `name`, if there is one.
    pub(crate) fn collation_named(&self, name: &QualifiedName) -> Option<CollationRef> {
        if name.auth == INFORMATION_SCHEMA {
            let collation = self.collations.get(&name.ident)?;
            return Some(CollationRef { collation: Arc::clone(collation), pad: default_pad(&name.ident) });
        }
        let made = self.catalog.collation(name)?;
        let collation = self.collations.get(&made.base)?;
        Some(CollationRef { collation: Arc::clone(collation), pad: made.pad })
    }

    /// The collation `c` is by, if not the default. A comparison by the
    /// default stays bare.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it names a collation that is not there.
    pub(crate) fn column_collation(&self, c: &ColumnDesc) -> Result<Option<CollationRef>> {
        let Some(name) = &c.collation else { return Ok(None) };
        let found = self.collation_named(name).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no collation {name}")))?;
        Ok((!found.is_default()).then_some(found))
    }

    /// `values`, of `columns` of `table`, each by its column's collation.
    /// A value is replaced by its sort key if the collation is not the
    /// default, so values equal by the collation are equal.
    ///
    /// # Errors
    ///
    /// As `column_collation`.
    pub(crate) fn normal(&self, table: &QualifiedName, columns: &[usize], values: &[Value]) -> Result<Vec<Value>> {
        let Some(desc) = self.catalog.table(table) else { return Ok(values.to_vec()) };
        let mut out = Vec::with_capacity(values.len());
        for (&c, v) in columns.iter().zip(values) {
            let collation = desc.columns.get(c).map_or(Ok(None), |column| self.column_collation(column))?;
            out.push(collation.map_or_else(|| Ok(v.clone()), |collation| collation.sort_key(v))?);
        }
        Ok(out)
    }

    /// `ix`, on columns of `table`, with what it derives from the table.
    /// That is what its key is collated by, and whether it holds keys with
    /// a null. The index of a UNIQUE NULLS NOT DISTINCT constraint holds
    /// them, and so does a B-tree index not a constraint's (RULES.md D403).
    /// Another unique index on the same columns does not, because it is
    /// made and dropped apart from the constraint. Its key's expressions
    /// are bound over the table's row as it is (`bound_keys`).
    ///
    /// # Errors
    ///
    /// As `column_collation` and `bound_keys`.
    pub(crate) fn with_derived(&self, ix: IndexDesc, table: &TableDesc) -> Result<IndexDesc> {
        let ix = self.bound_keys(ix, table)?;
        let collations = ix
            .columns
            .iter()
            .map(|&c| table.columns.get(c).map_or(Ok(None), |column| self.column_collation(column)))
            .collect::<Result<Vec<_>>>()?;
        // [EXTENSION] No key is a plug-in's sort key, because keys are made
        // under the index's locks, where no plug-in is called (RULES.md
        // D221, R-ERR-4).
        let what = format!("index {}", ix.name);
        collations.iter().flatten().try_for_each(|c| crate::value::collation::character_wise(c, &what))?;
        let collations = if collations.iter().any(Option::is_some) { collations } else { Vec::new() };
        let nulls = ix.unique && table.nulls_not_distinct(&ix.columns);
        // A hybrid index's parts each hold their own column's value, so it
        // is given keys with a null too (`index/vector/hybrid/index.rs`).
        let nulls = nulls || (ix.method == crate::index::vector::hybrid::HYBRID_METHOD && ix.columns.len() == 2);
        // A B-tree index not a constraint's holds them as well, so a probe
        // of its first columns finds the rows of a null in the others
        // (RULES.md D403).
        let nulls = nulls || (!ix.unique && ix.method == crate::index::BTREE_METHOD);
        Ok(IndexDesc { collations, nulls, ..ix })
    }

    /// [ISO/IEC 9075-2:2023 §5.4 SR13a, §10.7 SR1] The name of the collation
    /// a `<collate clause>` names, in a schema's definitions or a session's
    /// statement.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is none. SQLCODE -104 if `who`, its schema's
    /// owner alone or the session's cell, holds no USAGE on it \[§10.7
    /// AR1\].
    pub(crate) fn collation_of(&self, name: &TableName, who: Who<'_>) -> Result<QualifiedName> {
        let qn = collation_name(name);
        if self.collation_named(&qn).is_none() {
            return Err(SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075-2:2023 §10.7 SR1] no collation {qn}")).or_at(name.at));
        }
        let holds = self.catalog.collation(&qn).is_none_or(|c| c.usage_of(who, owner_of(&*self.catalog, &qn.auth)).0);
        if !holds {
            let msg = format!("[ISO/IEC 9075-2:2023 §10.7 AR1] {} holds no USAGE on collation {qn}", who.auth);
            return Err(SqlError::new(Code::Privilege, msg).or_at(name.at));
        }
        Ok(qn)
    }

    /// [ISO/IEC 9075-2:2023 §6.1 SR3, §11.4] The declared type collation of a
    /// column or domain of schema `schema`, of type `t` and domain `of`. It
    /// is the one `collate` names, or else its domain's.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if a `<collate clause>` is given for a type that is not
    /// a character string. Otherwise as `collation_of`.
    pub(super) fn declared_collation(
        &self,
        schema: &str,
        (t, of): (DataType, Option<&ColumnDomain>),
        collate: Option<&TableName>,
    ) -> Result<Option<QualifiedName>> {
        let Some(name) = collate else {
            return Ok(of.and_then(|d| self.catalog.domain(&d.name)).and_then(|d| d.collation.clone()));
        };
        if !t.is_character() {
            return Err(SqlError::new(
                Code::SyntaxRule,
                format!("[ISO/IEC 9075-2:2023 §6.1 SR3] a <collate clause> is of a character string, not {t}"),
            ));
        }
        self.collation_of(name, sole(&*self.catalog, owner_of(&*self.catalog, schema))).map(Some)
    }

    /// [ISO/IEC 9075-2:2023 §11.43] CREATE COLLATION `c` by `auth`, its name
    /// in `schema` if it names none.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if one of its name exists \[SR3\], or there is no
    /// collation it comes from \[SR4\]. SQLCODE -104 if `auth` holds no
    /// USAGE on that one \[AR2\].
    pub(super) fn create_collation(&mut self, (auth, schema): (&str, &str), c: &CollationDefinition) -> Result<Defined> {
        let name = qualify(&c.name, schema);
        if self.collation_named(&name).is_some() {
            return Err(
                SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075-2:2023 §11.43 SR3] collation {name} exists")).or_at(c.name.at)
            );
        }
        let from = self.collation_of(&c.from, sole(&*self.catalog, auth))?;
        let source = self.collation_named(&from).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no collation {from}")))?;
        let desc = CollationDesc { name, base: source.collation.name().to_owned(), pad: c.pad.unwrap_or(source.pad), usage: Vec::new() };
        let mut catalog = self.catalog.duplicate();
        catalog.put_collation(desc);
        self.catalog = Arc::from(catalog);
        Ok(Defined::default())
    }

    /// [ISO/IEC 9075-2:2023 §11.44] Drops collation `qn`, whose columns are
    /// reverted already (`Session::revert_columns`). Its domains revert too
    /// \[GR2\]. With `cascade`, the views and constraints that name it are
    /// dropped \[GR3\]. The generated columns that name it are gone already
    /// (`db/generated/named.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such collation \[SR2\]. Without
    /// `cascade`, SQLCODE -103 if a view, constraint or generated column
    /// names it \[SR4\].
    pub(super) fn drop_collation(&mut self, qn: &QualifiedName, cascade: bool) -> Result<Dropped> {
        self.made_collation(qn)?;
        let abandoned = self.naming_collation(qn, &|_| true);
        if !cascade && !abandoned.is_empty() {
            return Err(SqlError::new(
                Code::SyntaxRule,
                format!("[ISO/IEC 9075-2:2023 §11.44 SR4] {} names collation {qn}, so it is dropped only with CASCADE", abandoned.first()),
            ));
        }
        let (dropped, _) = self.destroy(Arc::clone(&self.catalog), &abandoned)?;
        let mut catalog = self.catalog.duplicate();
        for domain in self.catalog.domains().into_iter().filter(|d| d.collation.as_ref() == Some(qn)) {
            catalog.put_domain(DomainDesc { collation: None, ..domain.clone() });
        }
        for view in self.views_collated(qn, &|_| true) {
            catalog.remove_view(&view.name);
            catalog.add_views(vec![view]);
        }
        catalog.remove_collation(qn);
        self.catalog = Arc::from(catalog);
        Ok(dropped)
    }

    /// What names collation `qn` in its text, in the schemas `within` takes.
    /// A view is taken by its own schema, a table's or domain's constraint
    /// by the table's or domain's, an assertion by its own, and a generated
    /// column by its table's (`db/generated/named.rs`).
    pub(in crate::db) fn naming_collation(&self, qn: &QualifiedName, within: &dyn Fn(&str) -> bool) -> Abandoned {
        let names = |c: &ConstraintDesc| matches!(&c.kind, ConstraintKind::Check { text, .. } if collates(text, qn));
        let mut abandoned = Abandoned::default();
        let views = self.catalog.views().into_iter().filter(|v| within(&v.name.auth) && collates(&v.query, qn));
        abandoned.views = views.map(|v| v.name.clone()).collect();
        for t in self.catalog.tables().into_iter().filter(|t| within(&t.name.auth)) {
            abandoned
                .constraints
                .extend(t.constraints.iter().filter(|c| c.domain.is_none() && names(c)).map(|c| (t.name.clone(), c.clone())));
        }
        for d in self.catalog.domains().into_iter().filter(|d| within(&d.name.auth)) {
            abandoned.domain_constraints.extend(d.constraints.iter().filter(|c| names(c)).map(|c| (d.name.clone(), c.name.clone())));
        }
        let assertions = self.catalog.assertions().into_iter().filter(|a| within(&a.name.auth) && names(a));
        abandoned.assertions = assertions.map(|a| a.name.clone()).collect();
        abandoned.columns = self.generations_naming(Named::Collation(qn), within);
        abandoned
    }

    /// The views of a schema `within` takes with a column of collation
    /// `qn`, those columns made of the character set's [ISO/IEC 9075-2:2023
    /// §11.44 GR2, §12.7 GR12ad].
    pub(in crate::db) fn views_collated(&self, qn: &QualifiedName, within: &dyn Fn(&str) -> bool) -> Vec<ViewDesc> {
        let of = |v: &&ViewDesc| within(&v.name.auth) && v.columns.iter().any(|c| c.collation.as_ref() == Some(qn));
        let mut views: Vec<ViewDesc> = self.catalog.views().into_iter().filter(of).cloned().collect();
        for view in &mut views {
            view.columns.iter_mut().filter(|c| c.collation.as_ref() == Some(qn)).for_each(|c| c.collation = None);
        }
        views
    }

    /// [ISO/IEC 9075:1992 §11.2 GR5; ISO/IEC 9075-2:2023 §11.2 GR5] Drops the
    /// collations of schema `auth`, which is being dropped, each as DROP
    /// COLLATION with CASCADE drops it. The columns of other schemas'
    /// tables of it are reverted already (`Session::drop_object`).
    pub(super) fn drop_schema_collations(&mut self, auth: &str) -> Result<Dropped> {
        let mut dropped = Dropped::default();
        for qn in self.schema_collations(auth) {
            dropped.absorb(self.drop_collation(&qn, true)?);
        }
        Ok(dropped)
    }

    /// The descriptor of the collation `qn`, one a definition made.
    fn made_collation(&self, qn: &QualifiedName) -> Result<CollationDesc> {
        let found = self.catalog.collation(qn).cloned();
        found.ok_or_else(|| {
            SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075-2:2023 §10.7 SR1] no collation {qn} that a definition made"))
        })
    }

    /// `desc`, recorded.
    fn put_collation(&mut self, desc: CollationDesc) {
        let mut catalog = self.catalog.duplicate();
        catalog.put_collation(desc);
        self.catalog = Arc::from(catalog);
    }

    /// The version of each collation there is, to keep with a database.
    pub(super) fn collation_versions(&self) -> Vec<(String, String)> {
        self.collations.iter().map(|(name, c)| (name.clone(), c.version().to_owned())).collect()
    }

    /// Checks that each collation `catalog`'s columns and domains use is of
    /// the version `kept` says. An index holds the order it was made in, so
    /// a collation of another version would miss rows it has.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one is not.
    pub(super) fn check_collation_versions(&self, catalog: &dyn Catalog, kept: &[(String, String)]) -> Result<()> {
        let columns = catalog.tables().into_iter().flat_map(|t| t.columns.iter().filter_map(|c| c.collation.as_ref()));
        let domains = catalog.domains().into_iter().filter_map(|d| d.collation.as_ref());
        let used: BTreeSet<String> = columns.chain(domains).filter_map(|n| base_of(catalog, n)).collect();
        let now = self.collation_versions();
        match changed_collation(kept, &now, &used) {
            Some(name) => Err(SqlError::new(
                Code::Api,
                format!(
                    "[DESIGN] the database's indexes are in the order of another version of collation {name}, which this build does not have"
                ),
            )),
            None => Ok(()),
        }
    }
}

/// The built-in collation `name` orders by.
fn base_of(catalog: &dyn Catalog, name: &QualifiedName) -> Option<String> {
    if name.auth == INFORMATION_SCHEMA {
        return Some(name.ident.clone());
    }
    catalog.collation(name).map(|c| c.base.clone())
}

/// A collation of `used` that `kept` says was of a version other than `now`
/// has, or that `now` lacks, if any.
fn changed_collation<'u>(kept: &[(String, String)], now: &[(String, String)], used: &'u BTreeSet<String>) -> Option<&'u str> {
    let version = |list: &'_ [(String, String)], name: &str| list.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    used.iter().find(|name| version(kept, name) != version(now, name)).map(String::as_str)
}

/// Whether the search condition or query `text` has a `<collate clause>`
/// naming `qn` by its schema, as a collation a definition made is named.
pub(super) fn collates(text: &str, qn: &QualifiedName) -> bool {
    let Ok(tokens) = lex(text) else { return false };
    tokens.windows(4).any(|w| {
        let [collate, schema, period, name] = w else { return false };
        collate.tok == Tok::KeyWord(kw::COLLATE)
            && schema.tok == Tok::Identifier(qn.auth.clone())
            && period.tok == Tok::Delimiter(delim::PERIOD)
            && name.tok == Tok::Identifier(qn.ident.clone())
    })
}

/// [ISO/IEC 9075-2:2023 §5.4 SR13a] The name a `<collation name>` written
/// gives. It is of INFORMATION_SCHEMA if it names no schema.
fn collation_name(name: &TableName) -> QualifiedName {
    QualifiedName { auth: name.auth.clone().unwrap_or_else(|| INFORMATION_SCHEMA.to_owned()), ident: name.ident.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ConstraintAttributes, MemoryCatalog};
    use crate::value::Spelled;

    /// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §11.7] the index of a
    /// UNIQUE NULLS NOT DISTINCT constraint holds the keys with a null, as
    /// no other index derived from the table does. MC/DC of `unique &&
    /// not distinct`. The constraint's index of NULLS NOT DISTINCT holds
    /// them (both true). Another index on its columns does not (unique
    /// false). The index of a NULLS DISTINCT constraint does not (not
    /// distinct false). A hybrid index of two columns holds them too.
    #[test]
    fn the_index_of_a_nulls_not_distinct_key_holds_nulls() {
        let column = |name: &str| ColumnDesc {
            name: name.into(),
            data_type: DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric },
            not_null: false,
            default: None,
            domain: None,
            collation: None,
            generated: None,
        };
        let key = |at: usize, nulls_distinct: bool| ConstraintDesc {
            name: QualifiedName { auth: "A".into(), ident: format!("U{at}") },
            kind: ConstraintKind::Unique { columns: vec![at], primary: false, nulls_distinct, period: None },
            attributes: ConstraintAttributes::default(),
            domain: None,
        };
        let table = TableDesc {
            periods: Vec::new(),
            typed: None,
            name: QualifiedName { auth: "A".into(), ident: "T".into() },
            columns: vec![column("A"), column("B")],
            constraints: vec![key(0, false), key(1, true)],
            engine: String::new(),
            options: Vec::new(),
            generation: 0,
            temporary: None,
        };
        let st = State::with_builtins(Box::new(MemoryCatalog::default()));
        let index = |at: usize, unique: bool| IndexDesc {
            name: format!("I{at}"),
            table: table.name.clone(),
            columns: vec![at],
            method: String::new(),
            unique,
            options: Vec::new(),
            collations: Vec::new(),
            nulls: false,
            expressions: Vec::new(),
        };
        let nulls = |at: usize, unique: bool| st.with_derived(index(at, unique), &table).unwrap().nulls;
        assert!(nulls(0, true), "the constraint's index");
        assert!(!nulls(0, false), "another on its columns");
        assert!(!nulls(1, true), "of NULLS DISTINCT");
        let hybrid =
            |columns: Vec<usize>| IndexDesc { method: crate::index::vector::hybrid::HYBRID_METHOD.into(), columns, ..index(1, false) };
        assert!(st.with_derived(hybrid(vec![0, 1]), &table).unwrap().nulls, "a hybrid index, each part of its own column");
        assert!(!st.with_derived(hybrid(vec![1]), &table).unwrap().nulls, "a hybrid index of its text alone");
    }

    /// Verifies: [DESIGN] RULES.md D60. A collation a database uses, of
    /// another version or gone, is found. One it does not use, or of the
    /// same version, is not.
    #[test]
    fn a_changed_collation_is_found() {
        let pair = |n: &str, v: &str| (n.to_owned(), v.to_owned());
        let (kept, now) = ([pair("UNICODE", "1"), pair("OTHER", "1")], [pair("UNICODE", "2"), pair("OTHER", "1")]);
        let used = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<BTreeSet<String>>();
        assert_eq!(changed_collation(&kept, &now, &used(&["UNICODE"])), Some("UNICODE"));
        assert_eq!(changed_collation(&kept, &now, &used(&["OTHER"])), None);
        assert_eq!(changed_collation(&kept, &[pair("OTHER", "1")], &used(&["UNICODE"])), Some("UNICODE"), "gone");
        assert_eq!(changed_collation(&kept, &now, &used(&[])), None);
    }
}
