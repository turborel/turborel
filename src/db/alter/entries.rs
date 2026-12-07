//! \[EXTENSION\] (RULES.md D3784) The tables that hold a UNIQUE
//! constraint over the ranges of a spanning database. A row's primary key
//! leads its key, so two rows of one primary key lie on one range, and a
//! UNIQUE constraint whose columns hold the primary key's is held by each
//! range's own index. Any other UNIQUE constraint of a table spanning
//! ranges is held by a table of its own, its entries: a table of
//! DEFINITION_SCHEMA spanning the ranges under a span tag of its own,
//! keyed by the constraint's columns and holding, after them, the columns
//! of the primary key it lacks, so each entry names the row that holds
//! its key. An entry's key lies on one range, whose primary key index
//! holds it once, so two rows on two ranges cannot both hold a key.
//!
//! The entries are made with the table, or with ALTER TABLE ADD while the
//! table holds no row here, and dropped with the constraint or the table.
//! They are named by the table's span tag, which a rename keeps, and by
//! the constraint's name, so they are named alike on every range. The
//! statements of a transaction write them (`integrity/keys/entries.rs`).

use super::Made;
use crate::catalog::{Catalog, ColumnDesc, ConstraintAttributes, ConstraintDesc, ConstraintKind, QualifiedName, TableDesc};
use crate::db::State;
use crate::db::ddl::Dropped;
use crate::db::schema::catalog_span;
use crate::error::{Code, Result, SqlError};
use crate::system::DEFINITION_SCHEMA;
use crate::txn::Txn;

/// \[EXTENSION\] The word an entries table's name begins with.
const ENTRIES: &str = "UNIQUE";

/// \[EXTENSION\] The name of the entries of UNIQUE constraint `constraint`
/// of the table of span tag `tag`, in DEFINITION_SCHEMA.
pub(crate) fn entries_name(tag: u64, constraint: &QualifiedName) -> QualifiedName {
    let ident = format!("{ENTRIES} {tag} {} {}{}", constraint.auth.chars().count(), constraint.auth, constraint.ident);
    QualifiedName { auth: DEFINITION_SCHEMA.to_owned(), ident }
}

/// \[EXTENSION\] Whether `table` is the entries of a UNIQUE constraint,
/// which a statement writes for its constraint whatever its user may do,
/// as it writes an index.
pub(crate) fn is_entries(table: &QualifiedName) -> bool {
    table.auth == DEFINITION_SCHEMA && table.ident.starts_with(ENTRIES) && table.ident.as_bytes().get(ENTRIES.len()) == Some(&b' ')
}

/// \[EXTENSION\] The UNIQUE constraints of `desc` its entries hold, each
/// with its columns: those whose columns lack one of its primary key's, of
/// a persistent table spanning ranges with a primary key. A table with
/// none lies whole on one range (RULES.md D3771).
pub(crate) fn global_uniques(desc: &TableDesc) -> Vec<(&ConstraintDesc, &[usize])> {
    let Some(primary) = desc.primary_key().filter(|_| desc.span != 0 && desc.temporary.is_none()) else { return Vec::new() };
    let global = |c: &'_ ConstraintDesc| -> bool {
        let ConstraintKind::Unique { columns, primary: false, .. } = &c.kind else { return false };
        !primary.iter().all(|p| columns.contains(p))
    };
    desc.constraints
        .iter()
        .filter(|c| global(c))
        .filter_map(|c| if let ConstraintKind::Unique { columns, .. } = &c.kind { Some((c, columns.as_slice())) } else { None })
        .collect()
}

/// \[EXTENSION\] The columns of a row of `desc` its entry of a constraint
/// of `columns` holds: those columns, then those of its primary key they
/// lack.
pub(crate) fn entry_columns(desc: &TableDesc, columns: &[usize]) -> Vec<usize> {
    let primary = desc.primary_key().unwrap_or_default();
    columns.iter().copied().chain(primary.iter().copied().filter(|p| !columns.contains(p))).collect()
}

/// The error of a UNIQUE constraint over ranges its entries cannot hold,
/// as `what` says.
fn not_held(c: &ConstraintDesc, what: &str) -> SqlError {
    SqlError::new(
        Code::Unsupported,
        format!("[EXTENSION] RULES.md D3784: UNIQUE {}, whose columns leave out its table's primary key's, {what}", c.name),
    )
}

impl State {
    /// \[EXTENSION\] The entries of each UNIQUE constraint of `base` that
    /// needs them and has none in `catalog`, made there, each one's
    /// storage `made`'s if given. Returns what was made, by name.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 of a constraint NULLS NOT DISTINCT or
    /// WITHOUT OVERLAPS, which an entry keyed by its values cannot hold.
    /// As `place_table`.
    pub(in crate::db) fn make_entries(
        &mut self,
        catalog: &mut dyn Catalog,
        base: &TableDesc,
        made: Option<&Made>,
    ) -> Result<Vec<(QualifiedName, Made)>> {
        let mut out = Vec::new();
        for (c, columns) in global_uniques(base) {
            let name = entries_name(base.span, &c.name);
            if catalog.table(&name).is_some() {
                continue;
            }
            let ConstraintKind::Unique { nulls_distinct, period, .. } = &c.kind else { continue };
            if !nulls_distinct {
                return Err(not_held(c, "is not NULLS NOT DISTINCT in a table spanning ranges"));
            }
            if period.is_some() {
                return Err(not_held(c, "is not WITHOUT OVERLAPS in a table spanning ranges"));
            }
            let desc = self.entries_desc(&*catalog, base, (&name, columns));
            if catalog.schema_exists(DEFINITION_SCHEMA) {
                catalog.add_table(desc.clone());
            } else {
                catalog.create_schema(DEFINITION_SCHEMA, DEFINITION_SCHEMA, vec![desc.clone()]);
            }
            let placed = self.place_table(catalog, &desc, made.and_then(|m| m.of_table(&name)))?;
            out.push((name, placed));
        }
        Ok(out)
    }

    /// The descriptor of the entries `name` of a constraint of `columns` of
    /// `base`: those columns then those of its primary key they lack, keyed
    /// by the first, of its engine and options, a generation after the last
    /// of its name, and a span tag of its own.
    fn entries_desc(&self, catalog: &dyn Catalog, base: &TableDesc, (name, columns): (&QualifiedName, &[usize])) -> TableDesc {
        let held = entry_columns(base, columns);
        let columns_held = held
            .iter()
            .filter_map(|&at| base.columns.get(at))
            .map(|c| ColumnDesc {
                name: c.name.clone(),
                data_type: c.data_type.clone(),
                not_null: false,
                default: None,
                domain: None,
                collation: c.collation.clone(),
                generated: None,
            })
            .collect();
        let key = ConstraintDesc {
            name: QualifiedName { auth: DEFINITION_SCHEMA.to_owned(), ident: format!("{} KEY", name.ident) },
            kind: ConstraintKind::Unique { columns: (0..columns.len()).collect(), primary: true, nulls_distinct: true, period: None },
            attributes: ConstraintAttributes::default(),
            domain: None,
        };
        let mut desc = TableDesc {
            name: name.clone(),
            columns: columns_held,
            constraints: vec![key],
            periods: Vec::new(),
            typed: None,
            temporary: None,
            generation: self.retired.get(name).map_or(0, |g| g.saturating_add(1)),
            engine: base.engine.clone(),
            options: base.options.clone(),
            span: catalog_span(catalog, &self.jobs, name),
        };
        desc.refresh_not_null();
        desc
    }

    /// \[EXTENSION\] The entries of the UNIQUE constraints of `base` that
    /// need them, of `only` if given, dropped from `catalog`, their storage
    /// and indexes taken into `dropped`.
    pub(in crate::db) fn drop_entries(
        &mut self,
        catalog: &mut dyn Catalog,
        base: &TableDesc,
        only: Option<&QualifiedName>,
        dropped: &mut Dropped,
    ) {
        for (c, _) in global_uniques(base) {
            let name = entries_name(base.span, &c.name);
            if only.is_some_and(|o| *o != c.name) || catalog.table(&name).is_none() {
                continue;
            }
            for ix in self.catalog.indexes(&name) {
                catalog.remove_index(&ix.name);
                dropped.indexes.extend(self.indexes.remove(&ix.name));
            }
            catalog.remove_table(&name);
            let generation = self.generation_of(&name);
            self.retired.entry(name.clone()).and_modify(|g| *g = (*g).max(generation)).or_insert(generation);
            dropped.storage.extend(self.storage.remove(&name));
            dropped.names.push(name);
        }
    }

    /// \[EXTENSION\] The entries of a UNIQUE constraint ALTER TABLE added
    /// to `qn`, made if it needs them, `made`'s if given. A table that
    /// holds a row here, as transaction `tx` sees it, is refused, as its
    /// rows on other ranges cannot be entered by a definition each range
    /// runs alone.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if it holds one; as `make_entries`.
    pub(in crate::db) fn entries_added(
        &mut self,
        qn: &QualifiedName,
        (made, tx): (Option<&Made>, Option<&Txn>),
    ) -> Result<Vec<(QualifiedName, Made)>> {
        let base = self.base_table(qn)?;
        let wanted = global_uniques(&base).into_iter().find(|(c, _)| self.catalog.table(&entries_name(base.span, &c.name)).is_none());
        let Some((c, _)) = wanted else { return Ok(Vec::new()) };
        if let Some(tx) = tx
            && std::sync::Arc::clone(self.storage_of(qn)?).scan(tx.id, &[0]).next().is_some()
        {
            return Err(not_held(c, "is added to a table spanning ranges only while it holds no row"));
        }
        let mut catalog = self.catalog.duplicate();
        let made_now = self.make_entries(&mut *catalog, &base, made)?;
        self.catalog = std::sync::Arc::from(catalog);
        Ok(made_now)
    }
}
