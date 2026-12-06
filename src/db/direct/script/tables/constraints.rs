//! \[EXTENSION\] A table's constraints as the script writes them (RULES.md
//! D4170, D4171). Each is named as the catalog names it, with its
//! deferral modes [ISO/IEC 9075-2:2023 §10.8]. A NOT NULL is written
//! with its column, and a UNIQUE, a PRIMARY KEY or a CHECK of the table's
//! own rows in the CREATE TABLE. A CHECK whose names are of another
//! schema than the table's other texts is added by an ALTER TABLE of its
//! own, run in that schema. A CHECK that reads other tables, and every
//! foreign key, is added after the rows [§11.10], when the tables it
//! reads hold theirs, so tables that reference each other, and their rows,
//! need no order between them.
//!
//! A constraint another makes is left to it: a domain constraint's copy,
//! a period's constraint, and a typed table's on its self-referencing
//! column [§11.3 SR11c vii].

use super::super::{Acting, Item, Phase, Space, ident, qualified};
use super::columns::invoked;
use crate::catalog::{
    Catalog, ColumnDesc, Connection, ConstraintAttributes, ConstraintDesc, ConstraintKind, ForeignKey, MatchType, QualifiedName,
    ReferentialAction, TableDesc,
};

/// \[EXTENSION\] The kind of a statement that adds a constraint.
const CONSTRAINT: &str = "CONSTRAINT";

/// Where the script writes a table's constraints.
#[derive(Debug, Default)]
pub(super) struct Placed {
    /// Each column's NOT NULL constraints, by its position.
    pub not_null: Vec<Vec<String>>,
    /// The `<table constraint definition>`s of its CREATE TABLE.
    pub inline: Vec<String>,
    /// The statements that add the rest.
    pub added: Vec<Item>,
    /// What the constraints of its CREATE TABLE need defined before it,
    /// the node tables its CONNECTION constraints name.
    pub needs: Vec<(Space, QualifiedName)>,
}

/// Whom a table's statements are run as, and the schema its texts name.
pub(super) struct Who<'a> {
    /// Its schema's owner.
    pub acting: &'a Acting,
    /// The schema its CREATE TABLE's texts are resolved in, if any.
    pub names: Option<&'a str>,
}

/// Where each constraint of `desc` is written, read in `catalog`. Of a
/// partition, made of its parent, each is added by an ALTER TABLE, as its
/// CREATE TABLE writes none.
pub(super) fn placed(catalog: &dyn Catalog, desc: &TableDesc, who: &Who<'_>, partition: bool) -> Placed {
    let mut out = Placed { not_null: desc.columns.iter().map(|_| Vec::new()).collect(), ..Placed::default() };
    for c in desc.constraints.iter().filter(|c| !implicit(desc, c)) {
        let attributes = deferral(c.attributes);
        let head = format!("CONSTRAINT {}", qualified(&c.name));
        match &c.kind {
            ConstraintKind::NotNull(at) => {
                if let (Some(column), false) = (out.not_null.get_mut(*at), partition) {
                    column.push(format!("{head} NOT NULL{attributes}"));
                }
            }
            ConstraintKind::Unique { columns, primary, nulls_distinct, period } => {
                let words = match (primary, nulls_distinct) {
                    (true, _) => "PRIMARY KEY",
                    (false, true) => "UNIQUE",
                    (false, false) => "UNIQUE NULLS NOT DISTINCT",
                };
                let without = period.as_ref().map(|p| format!(", {} WITHOUT OVERLAPS", ident(p))).unwrap_or_default();
                let body = format!("{words} ({}{without}){attributes}", names(desc, columns));
                out.put(desc, (c, body, Phase::Before), who, partition);
            }
            ConstraintKind::ForeignKey(fk) => {
                if let Some(body) = referential(catalog, desc, fk) {
                    let item = added(desc, (c, &format!("{body}{attributes}")), Phase::After, who.acting);
                    out.added.push(item.needing(Space::Relation, &fk.table));
                }
            }
            ConstraintKind::Check { text, names: schema, reads, horizon } => {
                let others: Vec<QualifiedName> = reads.iter().filter(|r| **r != desc.name).cloned().collect();
                let body = format!("CHECK ({text}){attributes}");
                if others.is_empty() && who.names == Some(schema.as_str()) {
                    out.put(desc, (c, body, Phase::Before), who, partition);
                    continue;
                }
                let phase = if others.is_empty() { Phase::Before } else { Phase::After };
                let item = added(desc, (c, &body), phase, who.acting).naming(schema).needing_all(invoked(horizon));
                out.added.push(item.needing_all(others.into_iter().map(|r| (Space::Relation, r))));
            }
            ConstraintKind::Connection(connection) => {
                out.needs.extend(connection.clauses.iter().flat_map(|(f, t)| [f, t]).map(|n| (Space::Relation, n.clone())));
                out.put(desc, (c, format!("{}{attributes}", connected(connection)), Phase::Before), who, partition);
            }
        }
    }
    out
}

impl Placed {
    /// Puts `body`, constraint `c`'s, in `desc`'s CREATE TABLE, or of a
    /// partition adds it by an ALTER TABLE of `phase`.
    fn put(&mut self, desc: &TableDesc, (c, body, phase): (&ConstraintDesc, String, Phase), who: &Who<'_>, partition: bool) {
        if partition {
            let item = added(desc, (c, &body), phase, who.acting);
            self.added.push(match who.names {
                Some(schema) => item.naming(schema),
                None => item,
            });
            return;
        }
        self.inline.push(format!("CONSTRAINT {} {body}", qualified(&c.name)));
    }
}

/// [ISO/IEC 9075-2:2023 §11.10] The ALTER TABLE that adds constraint `c`,
/// of `body`, to `desc`, in `phase`, run as `acting`.
fn added(desc: &TableDesc, (c, body): (&ConstraintDesc, &str), phase: Phase, acting: &Acting) -> Item {
    let sql = format!("ALTER TABLE {} ADD CONSTRAINT {} {body}", qualified(&desc.name), qualified(&c.name));
    Item::new(phase, CONSTRAINT, sql).defining(Space::Other, &c.name).needing(Space::Relation, &desc.name).acted_by(acting.clone())
}

/// Whether `c`, of `desc`, is made by another of its definitions, so the
/// script writes it not. It is a copy of a domain's constraint
/// [ISO/IEC 9075:1992 §11.21 GR5], a period's constraint [ISO/IEC
/// 9075-2:2023 §11.3 SR2e v 2 B], or the UNIQUE or NOT NULL of a typed
/// table's self-referencing column [§11.3 SR11c vii, SR11d vii].
fn implicit(desc: &TableDesc, c: &ConstraintDesc) -> bool {
    if c.domain.is_some() || desc.periods.iter().any(|p| p.constraint.as_ref() == Some(&c.name)) {
        return true;
    }
    // A node's or edge's pseudo-column is NOT NULL as AS NODE or AS EDGE
    // makes it (RULES.md D4179).
    if let ConstraintKind::NotNull(at) = &c.kind
        && desc.columns.get(*at).is_some_and(ColumnDesc::hidden)
    {
        return true;
    }
    let Some(typed) = &desc.typed else { return false };
    let Some(own) = desc.columns.iter().position(|col| col.name == typed.self_referencing) else { return false };
    match &c.kind {
        ConstraintKind::NotNull(at) => *at == own,
        ConstraintKind::Unique { columns, primary, .. } => !primary && columns.as_slice() == [own],
        ConstraintKind::ForeignKey(_) | ConstraintKind::Check { .. } | ConstraintKind::Connection(_) => false,
    }
}

/// [ISO/IEC 9075-2:2023 §11.8] The body of the referential constraint
/// `fk` of `desc`, its referenced table read in `catalog`, if that table
/// is there.
fn referential(catalog: &dyn Catalog, desc: &TableDesc, fk: &ForeignKey) -> Option<String> {
    let parent = catalog.table(&fk.table)?;
    let (own, theirs) = match &fk.period {
        Some((own, theirs)) => (format!(", PERIOD {}", ident(own)), format!(", PERIOD {}", ident(theirs))),
        None => (String::new(), String::new()),
    };
    let matching = match fk.match_type {
        MatchType::Simple => "",
        MatchType::Partial => " MATCH PARTIAL",
        MatchType::Full => " MATCH FULL",
    };
    Some(format!(
        "FOREIGN KEY ({}{own}) REFERENCES {} ({}{theirs}){matching} ON UPDATE {} ON DELETE {}",
        names(desc, &fk.columns),
        qualified(&fk.table),
        names(parent, &fk.referenced),
        action(fk.on_update),
        action(fk.on_delete)
    ))
}

/// [ISO/IEC 9075-2:2023 §11.8] The `<referential action>` `a` is written as.
fn action(a: ReferentialAction) -> &'static str {
    match a {
        ReferentialAction::Cascade => "CASCADE",
        ReferentialAction::SetNull => "SET NULL",
        ReferentialAction::SetDefault => "SET DEFAULT",
        ReferentialAction::NoAction => "NO ACTION",
        ReferentialAction::Restrict => "RESTRICT",
    }
}

/// [ISO/IEC 9075-2:2023 §10.8] The `<constraint characteristics>` of
/// `a`, none of one NOT DEFERRABLE, which is INITIALLY IMMEDIATE.
fn deferral(a: ConstraintAttributes) -> &'static str {
    match (a.deferrable, a.initially_deferred) {
        (true, true) => " DEFERRABLE INITIALLY DEFERRED",
        (true, false) => " DEFERRABLE",
        (false, _) => "",
    }
}

/// The names of `desc`'s columns at `positions`, separated by commas.
fn names(desc: &TableDesc, positions: &[usize]) -> String {
    positions.iter().filter_map(|p| desc.columns.get(*p)).map(|c| ident(&c.name)).collect::<Vec<_>>().join(", ")
}

/// \[EXTENSION\] The `<connection constraint>` `c`, its pairs of node
/// tables and its delete rule (RULES.md D143).
fn connected(c: &Connection) -> String {
    let pairs: Vec<String> = c.clauses.iter().map(|(f, t)| format!("{} TO {}", qualified(f), qualified(t))).collect();
    format!("CONNECTION ({}){}", pairs.join(", "), if c.cascade { " ON DELETE CASCADE" } else { "" })
}
